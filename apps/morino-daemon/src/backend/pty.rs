//! Physical terminal processes belong to the daemon, not an observing window.
//! Each terminal is owned by one async task (or one thread when no runtime is
//! current) that owns its child, `rust-pty` master and bounded I/O queues, so
//! open terminals add no OS thread. Disconnect does not close it; explicit
//! close, workspace retirement and daemon drain do.
use std::{
    collections::{BTreeSet, HashMap, VecDeque},
    ffi::OsString,
    fmt::Display,
    fs::OpenOptions,
    future::poll_fn,
    io::ErrorKind,
    panic::AssertUnwindSafe,
    path::{Path, PathBuf},
    pin::Pin,
    sync::{
        Arc, Condvar, Mutex, OnceLock, TryLockError, Weak,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    task::{Context, Poll},
    thread::{self, JoinHandle},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use morino_api::{BackendId, ServiceId, WorkspaceKey, terminal_agents::TerminalAgentObservation};
use morino_domain::workspace::{
    SyncedTerminalStatus, TerminalAgentKind, TerminalAgentRestore, WorkspaceId, WorkspaceTerminalId,
};
use morino_host::{TerminalAgentAdmission, TerminalAgentReporter};
use morino_protocol::OperationRequest;
use morino_terminal_agents::{PreparedAgent, ShellIntegration, TerminalAgentOverrides};
use morino_wire::{
    WIRE_SCHEMA_VERSION,
    error::{WireBackendError, WireErrorCode},
    ids::{WirePath, WireTerminalAgentSnapshot, WireWorkspaceKey},
    pty::{
        MAX_PTY_STAGED_IMAGE_BYTES, OPERATION_PTY_CLOSE, OPERATION_PTY_FOCUS, OPERATION_PTY_LIST,
        OPERATION_PTY_LOOKUP, OPERATION_PTY_MAPPING, OPERATION_PTY_OPEN, OPERATION_PTY_READ,
        OPERATION_PTY_RESIZE, OPERATION_PTY_RESUME, OPERATION_PTY_STAGE_IMAGE, OPERATION_PTY_WRITE,
        WirePtyAgent, WirePtyAgentKind, WirePtyFocus, WirePtyListReply, WirePtyListRequest,
        WirePtyLookup, WirePtyMapping, WirePtyOpen, WirePtyOutput, WirePtyRead, WirePtyResize,
        WirePtySize, WirePtyStageImage, WirePtyStagedImage, WirePtyStatus, WirePtySummary,
        WirePtyTarget, WirePtyWrite,
    },
};
use rust_pty::{ExitStatus, NativePtySystem, PtyConfig, PtyMaster, PtySystem, WindowSize};
use serde_json::Value;
use tokio::{
    io::ReadBuf,
    runtime::{Handle, Runtime},
    sync::{
        Notify, mpsc,
        mpsc::error::{TryRecvError, TrySendError},
        watch,
    },
};

use super::{state::DaemonState, surface::SurfaceService};

mod foreground;
pub mod input;
mod live_osc;
mod program_status;
mod replay;
mod resume_osc;
mod supervised;

use input::WriteCompletion;
use morino_sync::PoisonExt;

pub(crate) struct AgentLaunch {
    pub request: Option<WirePtyAgent>,
    pub resume_only: bool,
    pub admission: TerminalAgentAdmission,
}

const OUTPUT_BYTES: usize = 1 << 20;
const READ_BYTES: usize = 64 << 10;
const WRITE_BYTES: usize = 16 << 10;
const INPUT_BYTES: usize = 1 << 20;
const EXIT_RETENTION: Duration = Duration::from_secs(60);

enum Input {
    Write(input::Write),
}

#[derive(Default)]
struct ResizeState {
    focus_origin: Option<u64>,
    origin_sizes: HashMap<u64, WirePtySize>,
    pending: Option<WirePtySize>,
    last_size: Option<WirePtySize>,
}

struct Output {
    first: u64,
    bytes: VecDeque<u8>,
    replay: replay::Replay,
    programs: program_status::ProgramStatus,
    status: WirePtyStatus,
    last_title: Option<String>,
    finished: Option<Instant>,
}

struct Terminal {
    workspace: WorkspaceKey,
    service: Mutex<ServiceId>,
    service_unbound: AtomicBool,
    identity: Option<String>,
    launch: Option<WirePtyAgent>,
    launch_overrides: Option<TerminalAgentOverrides>,
    resume_record: Option<resume_osc::Record>,
    preserve_resume: AtomicBool,
    handoff: AtomicBool,
    input: mpsc::Sender<Input>,
    close_tx: watch::Sender<bool>,
    closing: AtomicBool,
    output: Mutex<Output>,
    observers: Mutex<Vec<Weak<Notify>>>,
    resize_state: Mutex<ResizeState>,
    resize_notify: Arc<Notify>,
    worker: Mutex<Option<Worker>>,
    agent: Mutex<Option<TerminalAgentReporter>>,
    surface: Option<SurfaceService>,
}

#[derive(Default)]
struct State {
    stopping: bool,
    next: u64,
    terminals: HashMap<u64, Arc<Terminal>>,
}

#[derive(Default)]
pub struct PtyService {
    state: Mutex<State>,
    resume_root: Option<PathBuf>,
    container: Option<process_supervisor::container::client::ContainerClient>,
    surface: Mutex<Option<SurfaceService>>,
}

impl PtyService {
    pub(crate) fn with_resume_root_and_container(
        resume_root: PathBuf,
        container: Option<process_supervisor::container::client::ContainerClient>,
    ) -> Self {
        Self {
            resume_root: Some(resume_root),
            container,
            state: Mutex::default(),
            surface: Mutex::default(),
        }
    }

    pub(crate) fn set_surface(&self, surface: SurfaceService) {
        *self.surface.lock_or_recover() = Some(surface);
    }

    pub(crate) fn is_supervised(&self) -> bool {
        self.container.is_some()
    }
    #[cfg(test)]
    pub fn open(
        &self,
        workspace: WorkspaceKey,
        service: ServiceId,
        root: PathBuf,
        size: WirePtySize,
        identity: Option<String>,
        agent: AgentLaunch,
    ) -> Result<u64, WireBackendError> {
        self.open_for_origin(workspace, service, root, size, identity, agent, None, None)
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn open_for_origin(
        &self,
        workspace: WorkspaceKey,
        service: ServiceId,
        root: PathBuf,
        size: WirePtySize,
        identity: Option<String>,
        agent: AgentLaunch,
        origin: Option<u64>,
        launch_overrides: Option<TerminalAgentOverrides>,
    ) -> Result<u64, WireBackendError> {
        validate_size(size)?;
        if let Some(identity) = &identity {
            WorkspaceTerminalId::parse(identity)
                .map_err(|error| WireBackendError::invalid(error.to_string()))?;
        }
        let launch = agent.request.clone();
        if launch.as_ref().is_some_and(|agent| {
            identity
                .as_ref()
                .is_some_and(|identity| identity != &agent.terminal)
        }) {
            return Err(WireBackendError::invalid(
                "terminal identity disagrees with agent admission",
            ));
        }
        let mut state = self.state.lock_or_recover();
        state.terminals.retain(|_, terminal| {
            let finished = terminal.output.lock_or_recover().finished;
            !finished.is_some_and(|at| at.elapsed() >= EXIT_RETENTION)
        });
        if state.stopping {
            return Err(failure(
                WireErrorCode::Stopping,
                "daemon PTY service is stopping",
            ));
        }
        if let Some(identity) = &identity
            && let Some((id, terminal)) = state.terminals.iter().find(|(_, terminal)| {
                terminal.workspace == workspace
                    && terminal.identity.as_ref() == Some(identity)
                    && terminal.output.lock_or_recover().finished.is_none()
            })
        {
            if terminal.current_service() != service {
                return Err(failure(
                    WireErrorCode::StaleService,
                    "terminal identity belongs to another service",
                ));
            }
            if terminal.closing.load(Ordering::Acquire) {
                return Err(failure(
                    WireErrorCode::Stopping,
                    "terminal identity is still being closed",
                ));
            }
            if !terminal.matches_launch(launch.as_ref()) {
                return Err(failure(
                    WireErrorCode::Rejected,
                    "terminal identity belongs to another launch intent",
                ));
            }
            return Ok(*id);
        }
        let id = state
            .next
            .checked_add(1)
            .ok_or_else(|| failure(WireErrorCode::Busy, "PTY identity exhausted"))?;
        state.next = id;
        let (input, receive) = mpsc::channel(64);
        let (close_tx, close_rx) = watch::channel(false);
        let resume_record = launch.as_ref().and_then(|agent| {
            resume_osc::Record::for_terminal(
                self.resume_root.as_deref()?,
                &workspace,
                &agent.terminal,
            )
        });
        if agent.resume_only
            && !resume_record
                .as_ref()
                .is_some_and(resume_osc::Record::exists)
        {
            return Err(failure(
                WireErrorCode::NotFound,
                "no OSC 7577 resume record for this terminal",
            ));
        }
        let mut origin_sizes = HashMap::new();
        if let Some(origin) = origin {
            origin_sizes.insert(origin, size);
        }
        let terminal = Arc::new(Terminal {
            workspace,
            service: Mutex::new(service),
            service_unbound: AtomicBool::new(false),
            identity,
            launch,
            launch_overrides,
            resume_record,
            preserve_resume: AtomicBool::new(false),
            handoff: AtomicBool::new(false),
            input,
            close_tx,
            observers: Mutex::new(Vec::new()),
            resize_state: Mutex::new(ResizeState {
                focus_origin: origin,
                origin_sizes,
                pending: None,
                last_size: Some(size),
            }),
            resize_notify: Arc::new(Notify::new()),
            closing: AtomicBool::new(false),
            output: Mutex::new(Output {
                first: 0,
                bytes: VecDeque::new(),
                replay: replay::Replay::default(),
                programs: program_status::ProgramStatus::default(),
                status: WirePtyStatus::Starting,
                last_title: None,
                finished: None,
            }),
            worker: Mutex::new(None),
            agent: Mutex::new(None),
            surface: self.surface.lock_or_recover().clone(),
        });
        let owned = terminal.clone();
        let worker = if let Some(client) = self.container.clone() {
            let proc_id = supervised::format_proc_id(terminal.current_service().epoch, id);
            supervised::spawn_worker(owned, client, proc_id, root, size, receive, close_rx, agent)
        } else {
            spawn_terminal_worker(owned, root, size, receive, close_rx, agent)
                .map_err(io_failure)?
        };
        *terminal.worker.lock_or_recover() = Some(worker);
        state.terminals.insert(id, terminal);
        Ok(id)
    }
    fn get(
        &self,
        workspace: &WorkspaceKey,
        service: &ServiceId,
        id: u64,
    ) -> Result<Arc<Terminal>, WireBackendError> {
        let state = self.state.lock_or_recover();
        let terminal = state
            .terminals
            .get(&id)
            .ok_or_else(|| failure(WireErrorCode::NotFound, "PTY is no longer retained"))?;
        if &terminal.workspace != workspace || &terminal.current_service() != service {
            return Err(failure(
                WireErrorCode::Denied,
                "PTY belongs to another workspace incarnation",
            ));
        }
        Ok(terminal.clone())
    }
    /// Resolve a live logical identity without invoking adapter preparation or
    /// allocating a process. Missing native metadata must never imply Fresh.
    #[cfg(test)]
    pub fn lookup(
        &self,
        workspace: &WorkspaceKey,
        service: &ServiceId,
        identity: &str,
        agent: Option<WirePtyAgentKind>,
    ) -> Result<WirePtyMapping, WireBackendError> {
        self.lookup_for_origin(workspace, service, identity, agent, None)
    }

    pub(crate) fn lookup_for_origin(
        &self,
        workspace: &WorkspaceKey,
        service: &ServiceId,
        identity: &str,
        agent: Option<WirePtyAgentKind>,
        origin: Option<u64>,
    ) -> Result<WirePtyMapping, WireBackendError> {
        WorkspaceTerminalId::parse(identity)
            .map_err(|error| WireBackendError::invalid(error.to_string()))?;
        let state = self.state.lock_or_recover();
        if state.stopping {
            return Err(failure(
                WireErrorCode::Stopping,
                "daemon PTY service is stopping",
            ));
        }
        let (id, terminal) = state
            .terminals
            .iter()
            .find(|(_, terminal)| {
                terminal.workspace == *workspace
                    && terminal.identity.as_deref() == Some(identity)
                    && terminal.output.lock_or_recover().finished.is_none()
            })
            .ok_or_else(|| {
                failure(
                    WireErrorCode::NotFound,
                    "saved terminal process is no longer running",
                )
            })?;
        if terminal.current_service() != *service {
            return Err(failure(
                WireErrorCode::StaleService,
                "terminal identity belongs to another service",
            ));
        }
        if terminal.closing.load(Ordering::Acquire) {
            return Err(failure(
                WireErrorCode::Stopping,
                "terminal identity is still being closed",
            ));
        }
        if terminal.launch.as_ref().map(|launch| launch.kind) != agent {
            return Err(failure(
                WireErrorCode::Rejected,
                "terminal identity belongs to another launch intent",
            ));
        }
        let output = terminal.output.lock_or_recover();
        Ok(WirePtyMapping {
            schema: WIRE_SCHEMA_VERSION,
            workspace: WireWorkspaceKey::from(workspace),
            terminal: *id,
            first: output.first,
            next: output.first + output.bytes.len() as u64,
            focus_owned: terminal.is_focus_owner(origin),
            size: terminal.current_size(),
        })
    }
    pub fn mapping(
        &self,
        workspace: &WorkspaceKey,
        service: &ServiceId,
        id: u64,
    ) -> Result<WirePtyMapping, WireBackendError> {
        self.mapping_for_origin(workspace, service, id, None)
    }
    pub(crate) fn mapping_for_origin(
        &self,
        workspace: &WorkspaceKey,
        service: &ServiceId,
        id: u64,
        origin: Option<u64>,
    ) -> Result<WirePtyMapping, WireBackendError> {
        let terminal = self.get(workspace, service, id)?;
        let output = terminal.output.lock_or_recover();
        Ok(WirePtyMapping {
            schema: WIRE_SCHEMA_VERSION,
            workspace: WireWorkspaceKey::from(workspace),
            terminal: id,
            first: output.first,
            next: output.first + output.bytes.len() as u64,
            focus_owned: terminal.is_focus_owner(origin),
            size: terminal.current_size(),
        })
    }
    #[cfg(test)]
    pub fn read(
        &self,
        workspace: &WorkspaceKey,
        service: &ServiceId,
        id: u64,
        cursor: u64,
    ) -> Result<WirePtyOutput, WireBackendError> {
        self.read_limit_for_origin(workspace, service, id, cursor, READ_BYTES, None)
    }
    pub(crate) fn read_for_origin(
        &self,
        workspace: &WorkspaceKey,
        service: &ServiceId,
        id: u64,
        cursor: u64,
        origin: Option<u64>,
    ) -> Result<WirePtyOutput, WireBackendError> {
        self.read_limit_for_origin(workspace, service, id, cursor, READ_BYTES, origin)
    }
    pub(crate) fn watch(
        &self,
        workspace: &WorkspaceKey,
        service: &ServiceId,
        id: u64,
        signal: &Arc<Notify>,
    ) -> Result<(), WireBackendError> {
        let terminal = self.get(workspace, service, id)?;
        let mut observers = terminal.observers.lock_or_recover();
        observers.retain(|s| s.strong_count() > 0);
        observers.push(Arc::downgrade(signal));
        Ok(())
    }
    pub(crate) fn read_limit_for_origin(
        &self,
        workspace: &WorkspaceKey,
        service: &ServiceId,
        id: u64,
        cursor: u64,
        limit: usize,
        origin: Option<u64>,
    ) -> Result<WirePtyOutput, WireBackendError> {
        let terminal = self.get(workspace, service, id)?;
        let output = terminal.output.lock_or_recover();
        let end = output.first + output.bytes.len() as u64;
        if cursor > end {
            return Err(WireBackendError::invalid(
                "PTY cursor is ahead of the producer",
            ));
        }
        let gap = cursor < output.first;
        let start = cursor.max(output.first);
        let bytes: Vec<_> = output
            .bytes
            .iter()
            .skip((start - output.first) as usize)
            .take(limit.min(READ_BYTES))
            .copied()
            .collect();
        Ok(WirePtyOutput {
            schema: WIRE_SCHEMA_VERSION,
            first: output.first,
            next: start + bytes.len() as u64,
            gap,
            replay_prelude: if start == output.first {
                output.replay.prelude()
            } else {
                Vec::new()
            },
            bytes,
            status: output.status.clone(),
            program_status: output.programs.summary(),
            agent: terminal
                .agent
                .lock_or_recover()
                .as_ref()
                .map(|r| WireTerminalAgentSnapshot::from_api(&r.snapshot()))
                .transpose()?,
            focus_owned: terminal.is_focus_owner(origin),
            size: terminal.current_size(),
        })
    }
    #[cfg(test)]
    pub fn write(
        &self,
        workspace: &WorkspaceKey,
        service: &ServiceId,
        id: u64,
        bytes: Vec<u8>,
    ) -> Result<(), WireBackendError> {
        self.write_for_origin(workspace, service, id, bytes, None)
    }
    pub(crate) fn write_for_origin(
        &self,
        workspace: &WorkspaceKey,
        service: &ServiceId,
        id: u64,
        bytes: Vec<u8>,
        _origin: Option<u64>,
    ) -> Result<(), WireBackendError> {
        if bytes.is_empty() || bytes.len() > WRITE_BYTES {
            return Err(WireBackendError::invalid(
                "PTY writes require 1..=16384 bytes",
            ));
        }
        let terminal = self.get(workspace, service, id)?;
        if terminal.closing.load(Ordering::Acquire)
            || terminal.output.lock_or_recover().finished.is_some()
        {
            return Err(failure(WireErrorCode::Stopping, "PTY is closed"));
        }
        terminal
            .input
            .try_send(Input::Write(input::Write::new(bytes, None)))
            .map_err(|error| match error {
                TrySendError::Full(_) => failure(WireErrorCode::Busy, "PTY input queue is full"),
                TrySendError::Closed(_) => failure(WireErrorCode::Stopping, "PTY worker is closed"),
            })?;
        Ok(())
    }
    /// Nonblocking admission; completion follows the original OS writes, outside
    /// authority locks. Dropping admitted work completes Failed, never replays it.
    #[cfg(test)]
    pub(crate) fn write_observed(
        &self,
        workspace: &WorkspaceKey,
        service: &ServiceId,
        id: u64,
        bytes: Vec<u8>,
        completion: WriteCompletion,
    ) {
        self.write_observed_for_origin(workspace, service, id, bytes, None, completion);
    }
    pub(crate) fn write_observed_for_origin(
        &self,
        workspace: &WorkspaceKey,
        service: &ServiceId,
        id: u64,
        bytes: Vec<u8>,
        _origin: Option<u64>,
        completion: WriteCompletion,
    ) {
        let invalid = bytes.is_empty() || bytes.len() > WRITE_BYTES;
        let write = input::Write::new(bytes, Some(completion));
        if invalid {
            write.reject();
            return;
        }
        let terminal = match self.get(workspace, service, id) {
            Ok(terminal) => terminal,
            Err(_) => {
                write.reject();
                return;
            }
        };
        if terminal.closing.load(Ordering::Acquire)
            || terminal.output.lock_or_recover().finished.is_some()
        {
            write.reject();
            return;
        }
        match terminal.input.try_send(Input::Write(write)) {
            Ok(()) => {}
            Err(
                TrySendError::Full(Input::Write(write)) | TrySendError::Closed(Input::Write(write)),
            ) => write.reject(),
        }
    }
    #[cfg(test)]
    pub fn resize(
        &self,
        workspace: &WorkspaceKey,
        service: &ServiceId,
        id: u64,
        size: WirePtySize,
    ) -> Result<(), WireBackendError> {
        self.resize_for_origin(workspace, service, id, None, size)
    }
    pub(crate) fn resize_for_origin(
        &self,
        workspace: &WorkspaceKey,
        service: &ServiceId,
        id: u64,
        origin: Option<u64>,
        size: WirePtySize,
    ) -> Result<(), WireBackendError> {
        validate_size(size)?;
        let terminal = self.get(workspace, service, id)?;
        if terminal.closing.load(Ordering::Acquire)
            || terminal.output.lock_or_recover().finished.is_some()
        {
            return Err(failure(WireErrorCode::Stopping, "PTY is closed"));
        }
        terminal.queue_resize(origin, size);
        Ok(())
    }
    pub(crate) fn focus_for_origin(
        &self,
        workspace: &WorkspaceKey,
        service: &ServiceId,
        id: u64,
        origin: u64,
        size: Option<WirePtySize>,
    ) -> Result<(), WireBackendError> {
        if let Some(size) = size {
            validate_size(size)?;
        }
        let terminal = self.get(workspace, service, id)?;
        if terminal.closing.load(Ordering::Acquire)
            || terminal.output.lock_or_recover().finished.is_some()
        {
            return Err(failure(WireErrorCode::Stopping, "PTY is closed"));
        }
        terminal.claim_focus(origin, size);
        Ok(())
    }
    pub(crate) fn release_origin(&self, origin: u64) {
        let terminals: Vec<_> = self
            .state
            .lock_or_recover()
            .terminals
            .values()
            .cloned()
            .collect();
        for terminal in terminals {
            terminal.release_origin(origin);
        }
    }
    pub(crate) fn list(
        &self,
        workspace: &WorkspaceKey,
        service: &ServiceId,
    ) -> Result<WirePtyListReply, WireBackendError> {
        let state = self.state.lock_or_recover();
        if state.stopping {
            return Err(failure(
                WireErrorCode::Stopping,
                "daemon PTY service is stopping",
            ));
        }
        let mut terminals: Vec<WirePtySummary> = state
            .terminals
            .iter()
            .filter_map(|(&id, terminal)| {
                if &terminal.workspace != workspace || &terminal.current_service() != service {
                    return None;
                }
                let output = terminal.output.lock_or_recover();
                if output.finished.is_some() {
                    return None;
                }
                Some(WirePtySummary {
                    terminal: id,
                    identity: terminal.identity.clone(),
                    agent: terminal.launch.as_ref().map(|launch| launch.kind),
                    first: output.first,
                    next: output.first + output.bytes.len() as u64,
                    status: output.status.clone(),
                })
            })
            .collect();
        terminals.sort_by_key(|entry| entry.terminal);
        Ok(WirePtyListReply {
            schema: WIRE_SCHEMA_VERSION,
            terminals,
        })
    }
    pub fn close(
        &self,
        workspace: &WorkspaceKey,
        service: &ServiceId,
        id: u64,
    ) -> Result<(), WireBackendError> {
        let terminal = self.get(workspace, service, id)?;
        terminal.close();
        // The client may retire the tab only after the child and adapter
        // configuration have been cleaned up, not merely signalled.
        let result = terminal.join_until(Instant::now() + Duration::from_secs(4));
        if result.is_ok()
            && let Some(surface) = self.surface.lock_or_recover().clone()
            && let Some(raw_id) = &terminal.identity
            && let Ok(term_id) = WorkspaceTerminalId::parse(raw_id)
        {
            surface.on_terminal_closed(&terminal.workspace, &term_id);
        }
        result
    }
    pub(crate) fn live_terminal_ids(&self) -> BTreeSet<(WorkspaceId, WorkspaceTerminalId)> {
        self.state
            .lock_or_recover()
            .terminals
            .values()
            .filter_map(|terminal| {
                if terminal.closing.load(Ordering::Acquire) {
                    return None;
                }
                let raw_id = terminal.identity.as_ref()?;
                let term_id = WorkspaceTerminalId::parse(raw_id).ok()?;
                Some((terminal.workspace.workspace.clone(), term_id))
            })
            .collect()
    }
    pub(crate) fn has_workspace_terminals(&self, workspace: &WorkspaceKey) -> bool {
        self.state
            .lock_or_recover()
            .terminals
            .values()
            .any(|terminal| {
                &terminal.workspace == workspace
                    && (!matches!(
                        terminal.output.lock_or_recover().status,
                        WirePtyStatus::Exited { .. } | WirePtyStatus::Failed { .. }
                    ) || terminal
                        .worker
                        .lock_or_recover()
                        .as_ref()
                        .is_some_and(|worker| !worker.is_finished()))
            })
    }

    pub fn retire(&self, workspace: &WorkspaceKey) {
        let state = self.state.lock_or_recover();
        for terminal in state
            .terminals
            .values()
            .filter(|t| &t.workspace == workspace)
        {
            terminal.close();
        }
    }
    /// Close and join only the captured workspace's processes. Observing
    /// `closing` alone is not evidence that children or hook custody ended.
    pub fn drain_workspace(
        &self,
        workspace: &WorkspaceKey,
        deadline: Instant,
    ) -> Result<(), WireBackendError> {
        self.retire(workspace);
        let terminals: Vec<_> = self
            .state
            .lock_or_recover()
            .terminals
            .values()
            .filter(|terminal| &terminal.workspace == workspace)
            .cloned()
            .collect();
        for terminal in terminals {
            terminal.join_until(deadline)?;
        }
        self.state
            .lock_or_recover()
            .terminals
            .retain(|_, terminal| &terminal.workspace != workspace);
        Ok(())
    }
    pub fn begin_shutdown(&self) {
        let mut state = self.state.lock_or_recover();
        state.stopping = true;
        for terminal in state.terminals.values() {
            if !terminal.closing.load(Ordering::Acquire) {
                terminal.preserve_resume.store(true, Ordering::Release);
            }
            terminal.close();
        }
    }
    /// Checkpoint and detach all live supervised PTYs without killing their
    /// physical child processes in `process-supervisor`.
    pub fn begin_handoff(&self) {
        let mut state = self.state.lock_or_recover();
        state.stopping = true;
        for terminal in state.terminals.values() {
            if !terminal.closing.load(Ordering::Acquire) {
                terminal.preserve_resume.store(true, Ordering::Release);
                terminal.handoff.store(true, Ordering::Release);
                let _ = terminal.close_tx.send(true);
            } else {
                terminal.close();
            }
        }
    }
    pub fn drain_handoff(&self, deadline: Instant) -> Result<(), WireBackendError> {
        self.begin_handoff();
        let terminals: Vec<_> = self
            .state
            .lock_or_recover()
            .terminals
            .values()
            .cloned()
            .collect();
        for terminal in terminals {
            terminal.join_until(deadline)?;
        }
        Ok(())
    }
    /// Adopt live PTY processes already hosted by `process-supervisor`.
    /// Waits briefly for each adopted ring buffer to drain into `Output` so
    /// reconnecting clients observe `gap == false` before the socket binds.
    pub async fn adopt_from_supervisor(&self, service: ServiceId) -> usize {
        let Some(client) = self.container.clone() else {
            return 0;
        };
        let Ok(summaries) = client.proc_list().await else {
            return 0;
        };
        let mut adopted = 0usize;
        let mut ready_waiters = Vec::new();
        for summary in summaries {
            if summary.mode_kind != supervised::PTY_CHECKPOINT_KIND {
                continue;
            }
            let Some(cp) = supervised::parse_checkpoint(&summary) else {
                if !summary.running {
                    let _ = client.proc_close(&summary.id, 100).await;
                }
                continue;
            };
            if !summary.running {
                if let Some(dir) = &cp.shell_dir {
                    ShellIntegration::cleanup_dir(dir);
                }
                if let Some(dir) = &cp.hook_dir {
                    PreparedAgent::cleanup_hook_dir(dir);
                }
                let _ = client.proc_close(&summary.id, 100).await;
                continue;
            }
            let (Ok(backend), Ok(workspace_id)) = (
                BackendId::parse(cp.workspace_backend.clone()),
                WorkspaceId::parse(cp.workspace_id.clone()),
            ) else {
                continue;
            };
            let workspace = WorkspaceKey {
                backend,
                workspace: workspace_id,
            };
            let id = {
                let mut state = self.state.lock_or_recover();
                let Some(next) = state.next.checked_add(1) else {
                    break;
                };
                state.next = next;
                next
            };
            let (input, receive) = mpsc::channel(64);
            let (close_tx, close_rx) = watch::channel(false);
            let resume_record = cp.launch.as_ref().and_then(|agent| {
                resume_osc::Record::for_terminal(
                    self.resume_root.as_deref()?,
                    &workspace,
                    &agent.terminal,
                )
            });
            let terminal = Arc::new(Terminal {
                workspace,
                service: Mutex::new(service.clone()),
                service_unbound: AtomicBool::new(true),
                identity: cp.identity.clone(),
                launch: cp.launch.clone(),
                launch_overrides: None,
                resume_record,
                preserve_resume: AtomicBool::new(false),
                handoff: AtomicBool::new(false),
                input,
                close_tx,
                observers: Mutex::new(Vec::new()),
                resize_state: Mutex::new(ResizeState {
                    last_size: Some(cp.size),
                    ..ResizeState::default()
                }),
                resize_notify: Arc::new(Notify::new()),
                closing: AtomicBool::new(false),
                output: Mutex::new(Output {
                    first: 0,
                    bytes: VecDeque::new(),
                    replay: replay::Replay::default(),
                    programs: program_status::ProgramStatus::default(),
                    status: WirePtyStatus::Starting,
                    last_title: None,
                    finished: None,
                }),
                worker: Mutex::new(None),
                agent: Mutex::new(None),
                surface: self.surface.lock_or_recover().clone(),
            });
            let (ready_tx, ready_rx) = tokio::sync::oneshot::channel();
            let worker = supervised::adopt_worker(
                terminal.clone(),
                client.clone(),
                summary,
                cp,
                receive,
                close_rx,
                ready_tx,
            );
            *terminal.worker.lock_or_recover() = Some(worker);
            self.state.lock_or_recover().terminals.insert(id, terminal);
            ready_waiters.push(ready_rx);
            adopted += 1;
        }
        for waiter in ready_waiters {
            let _ = tokio::time::timeout(Duration::from_millis(250), waiter).await;
        }
        adopted
    }
    pub fn drain(&self, deadline: Instant) -> Result<(), WireBackendError> {
        self.begin_shutdown();
        let terminals: Vec<_> = self
            .state
            .lock_or_recover()
            .terminals
            .values()
            .cloned()
            .collect();
        for terminal in terminals {
            terminal.join_until(deadline)?;
        }
        Ok(())
    }
    /// Binds supervisor-adopted PTYs for `workspace` to the real `LocalBackend`
    /// `ServiceId` allocated when that workspace is first acquired after a reload.
    /// One-shot per adopted terminal: once bound, subsequent workspace incarnations
    /// remain strictly fenced with `StaleService`.
    pub(crate) fn rebind_adopted_workspace(&self, workspace: &WorkspaceKey, service: &ServiceId) {
        let state = self.state.lock_or_recover();
        for terminal in state.terminals.values() {
            if &terminal.workspace == workspace
                && terminal
                    .service_unbound
                    .compare_exchange(true, false, Ordering::AcqRel, Ordering::Acquire)
                    .is_ok()
            {
                *terminal.service.lock_or_recover() = service.clone();
            }
        }
    }
}
impl Drop for PtyService {
    fn drop(&mut self) {
        self.begin_shutdown();
    }
}
impl Terminal {
    fn current_service(&self) -> ServiceId {
        self.service.lock_or_recover().clone()
    }

    /// Test hook: the owner is a runtime task rather than a dedicated thread.
    #[cfg(test)]
    fn runs_as_runtime_task(&self) -> bool {
        self.worker
            .lock_or_recover()
            .as_ref()
            .is_some_and(|worker| matches!(worker, Worker::Task { .. }))
    }

    fn join_until(&self, deadline: Instant) -> Result<(), WireBackendError> {
        loop {
            let worker = match self.worker.try_lock() {
                Ok(worker) => Some(worker),
                Err(TryLockError::Poisoned(error)) => Some(error.into_inner()),
                Err(TryLockError::WouldBlock) => None,
            };
            if let Some(mut worker) = worker
                && worker.as_ref().is_none_or(Worker::is_finished)
            {
                return worker.take().map_or(Ok(()), |worker| {
                    worker
                        .join()
                        .map_err(|_| failure(WireErrorCode::WorkerFailed, "PTY join failed"))
                });
            }
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return Err(failure(
                    WireErrorCode::DeadlineExceeded,
                    "PTY cleanup deadline exceeded",
                ));
            }
            thread::sleep(remaining.min(Duration::from_millis(2)));
        }
    }

    fn current_size(&self) -> Option<WirePtySize> {
        self.resize_state.lock_or_recover().last_size
    }

    fn is_focus_owner(&self, origin: Option<u64>) -> bool {
        match origin {
            Some(origin) => self.resize_state.lock_or_recover().focus_origin == Some(origin),
            None => true,
        }
    }

    fn claim_focus(&self, origin: u64, size: Option<WirePtySize>) {
        let mut notify_resize = false;
        {
            let mut resize = self.resize_state.lock_or_recover();
            resize.focus_origin = Some(origin);
            if let Some(size) = size {
                resize.origin_sizes.insert(origin, size);
            }
            if let Some(&target_size) = resize.origin_sizes.get(&origin)
                && resize.last_size != Some(target_size)
            {
                resize.last_size = Some(target_size);
                resize.pending = Some(target_size);
                notify_resize = true;
            }
        }
        if notify_resize {
            self.resize_notify.notify_one();
        }
        self.output_changed();
    }

    fn queue_resize(&self, origin: Option<u64>, size: WirePtySize) {
        let mut notify = false;
        let mut size_changed = false;
        {
            let mut resize = self.resize_state.lock_or_recover();
            match origin {
                Some(origin) => {
                    resize.origin_sizes.insert(origin, size);
                    if resize.focus_origin == Some(origin) {
                        size_changed = resize.last_size != Some(size);
                        resize.last_size = Some(size);
                        resize.pending = Some(size);
                        notify = true;
                    }
                }
                None => {
                    size_changed = resize.last_size != Some(size);
                    resize.last_size = Some(size);
                    resize.pending = Some(size);
                    notify = true;
                }
            }
        }
        if notify {
            self.resize_notify.notify_one();
            if size_changed {
                self.output_changed();
            }
        }
    }

    fn release_origin(&self, origin: u64) {
        let focus_cleared = {
            let mut resize = self.resize_state.lock_or_recover();
            resize.origin_sizes.remove(&origin);
            if resize.focus_origin == Some(origin) {
                resize.focus_origin = None;
                true
            } else {
                false
            }
        };
        if focus_cleared {
            self.output_changed();
        }
    }

    fn take_pending_resize(&self) -> Option<WirePtySize> {
        self.resize_state.lock_or_recover().pending.take()
    }

    fn output_changed(&self) {
        self.observers.lock_or_recover().retain(|observer| {
            if let Some(signal) = observer.upgrade() {
                signal.notify_one();
                true
            } else {
                false
            }
        });
    }
    fn matches_launch(&self, requested: Option<&WirePtyAgent>) -> bool {
        match (self.launch.as_ref(), requested) {
            (None, None) => true,
            (Some(initial), Some(requested))
                if initial.terminal == requested.terminal && initial.kind == requested.kind =>
            {
                // A saved Dock leaf carries the currently observed native target,
                // not necessarily the fresh/resume intent used to start this PTY.
                // Once selection is observed, even an exact original intent must
                // not reattach to a different (or explicitly cleared) session.
                if let Some(locator) = &requested.restore
                    && let Some(reporter) = self.agent.lock_or_recover().as_ref()
                {
                    let snapshot = reporter.snapshot();
                    if snapshot.resume_observed {
                        return snapshot.kind == requested.kind.into()
                            && snapshot.resume_locator.as_ref() == Some(locator);
                    }
                }
                initial == requested
            }
            _ => false,
        }
    }
    fn close(&self) {
        if !self.closing.swap(true, Ordering::AcqRel)
            && let Some(reporter) = self.agent.lock_or_recover().as_ref()
        {
            reporter.observe(TerminalAgentObservation::Stopping);
        }
        let _ = self.close_tx.send(true);
    }
}

impl Output {
    fn append(&mut self, bytes: &[u8]) {
        self.bytes.extend(bytes);
        if self.bytes.len() > OUTPUT_BYTES {
            let remove = self.bytes.len() - OUTPUT_BYTES;
            let (front, back) = self.bytes.as_slices();
            self.replay.evict(&front[..remove.min(front.len())]);
            self.replay
                .evict(&back[..remove.saturating_sub(front.len())]);
            self.bytes.drain(..remove);
            self.first += remove as u64;
        }
    }
}
fn validate_size(size: WirePtySize) -> Result<(), WireBackendError> {
    if size.rows == 0 || size.columns == 0 || size.rows > 1000 || size.columns > 1000 {
        Err(WireBackendError::invalid(
            "PTY dimensions require 1..=1000 rows and columns",
        ))
    } else {
        Ok(())
    }
}
fn window_size(size: WirePtySize) -> WindowSize {
    WindowSize::with_pixels(size.columns, size.rows, size.pixel_width, size.pixel_height)
}
fn failure(code: WireErrorCode, detail: impl Into<String>) -> WireBackendError {
    WireBackendError::new(code, detail)
}
fn io_failure(error: impl Display) -> WireBackendError {
    failure(WireErrorCode::WorkerFailed, error.to_string())
}

struct Child {
    inner: <NativePtySystem as PtySystem>::Child,
    process: Option<u32>,
    #[cfg(unix)]
    foreground: Option<libc::pid_t>,
}
impl Drop for Child {
    fn drop(&mut self) {
        // Unwind and I/O-error paths retain the same process-group custody as
        // normal close. Never abandon a foreground child when the shell dies.
        #[cfg(unix)]
        if let Some(process) = self.process {
            signal_groups(process, self.foreground, libc::SIGKILL);
        }
        if !matches!(self.inner.try_wait(), Ok(Some(_))) {
            let _ = self.inner.kill();
        }
    }
}
#[cfg(unix)]
fn signal_groups(shell: u32, foreground: Option<libc::pid_t>, signal: libc::c_int) {
    if let Some(group) = foreground.filter(|group| {
        *group > 0
            && unsafe { libc::getsid(*group) } == shell as i32
            && *group != unsafe { libc::getpgrp() }
    }) {
        unsafe {
            libc::kill(-group, signal);
        }
    }
    if shell > 0
        && shell <= i32::MAX as u32
        && unsafe { libc::getsid(shell as i32) } == shell as i32
        && shell as i32 != unsafe { libc::getpgrp() }
    {
        unsafe {
            libc::kill(-(shell as i32), signal);
        }
    }
}
#[cfg(unix)]
fn foreground_process_group(fd: std::os::unix::io::RawFd) -> Option<libc::pid_t> {
    let pgid = unsafe { libc::tcgetpgrp(fd) };
    (pgid > 0).then_some(pgid)
}
fn exit_code(status: ExitStatus) -> u32 {
    match status {
        ExitStatus::Exited(code) => u32::try_from(code).unwrap_or(1),
        #[cfg(unix)]
        ExitStatus::Signaled(signal) => 128 + u32::try_from(signal).unwrap_or(1),
        #[cfg(windows)]
        ExitStatus::Terminated(code) => code,
    }
}
/// One terminal's owner. It is a task when a runtime is current and a thread
/// otherwise, so every call site keeps the same finish/join contract.
enum Worker {
    Thread(JoinHandle<()>),
    Task {
        handle: tokio::task::JoinHandle<()>,
        done: Arc<(Mutex<bool>, Condvar)>,
    },
}

impl Worker {
    fn is_finished(&self) -> bool {
        match self {
            Self::Thread(handle) => handle.is_finished(),
            Self::Task { handle, done } => *done.0.lock_or_recover() || handle.is_finished(),
        }
    }

    fn join(self) -> thread::Result<()> {
        match self {
            Self::Thread(handle) => handle.join(),
            Self::Task { handle, done } => {
                let guard = done.0.lock_or_recover();
                let guard = done
                    .1
                    .wait_while(guard, |finished| !*finished && !handle.is_finished())
                    .unwrap_or_else(|poison| poison.into_inner());
                if *guard {
                    Ok(())
                } else {
                    Err(Box::new("PTY task ended abnormally"))
                }
            }
        }
    }
}

enum Outcome {
    Result(anyhow::Result<u32>),
    Panicked,
}

/// Publish one terminal's terminal state exactly once, including on unwind.
fn finish(owned: &Terminal, outcome: Outcome) {
    if owned.handoff.load(Ordering::Acquire) {
        return;
    }
    if let Some(record) = &owned.resume_record
        && !owned.preserve_resume.load(Ordering::Acquire)
        && (owned.closing.load(Ordering::Acquire) || matches!(&outcome, Outcome::Result(Ok(_))))
    {
        let _ = record.remove();
    }
    if let Some(reporter) = owned.agent.lock_or_recover().as_ref() {
        match &outcome {
            Outcome::Result(Ok(code)) => reporter.observe(TerminalAgentObservation::Exited {
                code: owned.launch.as_ref().map(|_| *code),
            }),
            Outcome::Result(_) if owned.launch.is_none() => {
                // A discovered foreground process was already alive; worker
                // failure is not evidence that it failed to start.
                reporter.observe(TerminalAgentObservation::Exited { code: None });
            }
            _ => reporter.observe(TerminalAgentObservation::StartFailed),
        }
    }
    let mut output = owned.output.lock_or_recover();
    match outcome {
        Outcome::Result(Ok(code)) => output.status = WirePtyStatus::Exited { code },
        Outcome::Result(Err(error)) => {
            output.status = WirePtyStatus::Failed {
                detail: error.to_string(),
            }
        }
        Outcome::Panicked => {
            output.status = WirePtyStatus::Failed {
                detail: "PTY worker panicked".into(),
            }
        }
    }
    output.programs.foreground_ended();
    output.finished = Some(Instant::now());
    let closing = owned.closing.load(Ordering::Acquire);
    let exited_status = (!closing).then(|| match &output.status {
        WirePtyStatus::Exited { code } => SyncedTerminalStatus::Exited { code: *code },
        WirePtyStatus::Failed { detail } => SyncedTerminalStatus::Failed {
            detail: detail.clone(),
        },
        WirePtyStatus::Starting | WirePtyStatus::Running => {
            SyncedTerminalStatus::Exited { code: 0 }
        }
    });
    drop(output);
    if let Some(surface) = &owned.surface
        && let Some(raw_id) = &owned.identity
        && let Ok(term_id) = WorkspaceTerminalId::parse(raw_id)
    {
        if closing {
            surface.on_terminal_closed(&owned.workspace, &term_id);
        } else if let Some(status) = exited_status {
            surface.on_terminal_exited(&owned.workspace, &term_id, status);
        }
    }
    owned.output_changed();
}

fn spawn_terminal_worker(
    owned: Arc<Terminal>,
    root: PathBuf,
    size: WirePtySize,
    receive: mpsc::Receiver<Input>,
    close_rx: watch::Receiver<bool>,
    agent: AgentLaunch,
) -> std::io::Result<Worker> {
    if let Ok(handle) = Handle::try_current() {
        let done = Arc::new((Mutex::new(false), Condvar::new()));
        let task_done = Arc::clone(&done);
        let task_owned = Arc::clone(&owned);
        let task = handle.spawn(async move {
            struct Publish {
                owned: Arc<Terminal>,
                outcome: Option<Outcome>,
                done: Arc<(Mutex<bool>, Condvar)>,
            }
            impl Drop for Publish {
                fn drop(&mut self) {
                    finish(
                        &self.owned,
                        self.outcome.take().unwrap_or(Outcome::Panicked),
                    );
                    *self.done.0.lock_or_recover() = true;
                    self.done.1.notify_all();
                }
            }
            let mut publish = Publish {
                owned: Arc::clone(&task_owned),
                outcome: None,
                done: task_done,
            };
            let outcome = run(task_owned, root, size, receive, close_rx, agent).await;
            publish.outcome = Some(Outcome::Result(outcome));
        });
        return Ok(Worker::Task { handle: task, done });
    }
    // Standalone callers and tests have no ambient runtime.
    let handle = thread::Builder::new()
        .name("daemon-pty".into())
        .spawn(move || {
            let outcome = std::panic::catch_unwind(AssertUnwindSafe(|| {
                fallback_runtime().block_on(run(
                    Arc::clone(&owned),
                    root,
                    size,
                    receive,
                    close_rx,
                    agent,
                ))
            }));
            finish(
                &owned,
                match outcome {
                    Ok(result) => Outcome::Result(result),
                    Err(_) => Outcome::Panicked,
                },
            );
        })?;
    Ok(Worker::Thread(handle))
}

fn fallback_runtime() -> &'static Runtime {
    static RUNTIME: OnceLock<Runtime> = OnceLock::new();
    RUNTIME.get_or_init(|| {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("PTY fallback runtime starts")
    })
}

/// Blocking agent/shell preparation off the runtime, then async `rust-pty` spawn and I/O loop.
async fn run(
    terminal: Arc<Terminal>,
    root: PathBuf,
    size: WirePtySize,
    receive: mpsc::Receiver<Input>,
    close_rx: watch::Receiver<bool>,
    agent: AgentLaunch,
) -> anyhow::Result<u32> {
    let setup_terminal = Arc::clone(&terminal);
    let spec =
        tokio::task::spawn_blocking(move || prepare_launch(&setup_terminal, root, size, agent))
            .await
            .map_err(|error| anyhow::anyhow!("PTY setup did not complete: {error}"))??;
    let Some(spec) = spec else {
        return Ok(0);
    };
    let Some(prepared) = spawn_pty(&terminal, spec).await? else {
        return Ok(0);
    };
    drive(&terminal, prepared, receive, close_rx).await
}

struct LaunchSpec {
    program: OsString,
    args: Vec<OsString>,
    extra_env: Vec<(OsString, OsString)>,
    root: PathBuf,
    size: WirePtySize,
    prepared: Option<PreparedAgent>,
    integration: Option<ShellIntegration>,
    observer: Option<foreground::Observer>,
}

/// Blocking part of one terminal: native adapter configuration and shell
/// integration prep. Runs on the blocking pool because adapter helpers may
/// execute a helper process before any I/O starts.
fn prepare_launch(
    terminal: &Terminal,
    root: PathBuf,
    size: WirePtySize,
    agent: AgentLaunch,
) -> anyhow::Result<Option<LaunchSpec>> {
    if terminal.closing.load(Ordering::Acquire) {
        return Ok(None);
    }
    let helper = std::env::current_exe()?;
    let integration = ShellIntegration::prepare(&helper).ok();
    let launch_overrides = terminal
        .launch_overrides
        .as_ref()
        .filter(|overrides| !overrides.is_empty());
    let mut shell = default_shell_command(None);
    if let Some(request) = &agent.request
        && launch_overrides.is_none()
        && !agent.resume_only
        && request.restore.is_none()
        && terminal.resume_record.is_none()
        && let Some(configured) = integration.as_ref().and_then(|integration| {
            integration.configure_profile(Path::new(&shell.0), &root, request.kind.into())
        })
    {
        (shell.1, shell.2) = configured;
        return shell_launch_spec(terminal, root, size, agent, integration, shell).map(Some);
    }
    // A validated protocol command runs as this terminal's foreground job;
    // an adapter locator keeps the adapter's own exact-session restore.
    let mut command: Option<(Vec<String>, PathBuf)> = None;
    let restore = agent
        .request
        .as_ref()
        .and_then(|request| request.restore.clone());
    let locator = if let Some(record) = &terminal.resume_record {
        match restore {
            None if agent.resume_only => match record.consume()? {
                Some(Some(selection)) => match selection {
                    resume_osc::Selection::Locator(locator) => Some(locator),
                    resume_osc::Selection::Command { argv, cwd } => {
                        command = Some((argv, cwd));
                        None
                    }
                },
                _ => anyhow::bail!("the OSC 7577 resume record is unavailable"),
            },
            Some(fallback) => match record.consume()? {
                Some(Some(selection)) => match selection {
                    resume_osc::Selection::Locator(locator) => Some(locator),
                    resume_osc::Selection::Command { argv, cwd } => {
                        command = Some((argv, cwd));
                        None
                    }
                },
                Some(None) => {
                    anyhow::bail!("the OSC 7577 resume record was cleared or already tried")
                }
                None => Some(fallback),
            },
            None => {
                record.remove()?;
                None
            }
        }
    } else {
        restore
    };
    if let Some((argv, cwd)) = command {
        let configured = integration.as_ref().and_then(|integration| {
            let (program, rest) = argv.split_first()?;
            let rest: Vec<OsString> = rest.iter().map(OsString::from).collect();
            integration.configure_command(Path::new(&shell.0), &cwd, program.as_ref(), &rest)
        });
        let Some(configured) = configured else {
            anyhow::bail!("the OSC 7577 resume command cannot be launched here");
        };
        (shell.1, shell.2) = configured;
        return shell_launch_spec(terminal, cwd, size, agent, integration, shell).map(Some);
    }
    let prepared = if let Some(request) = &agent.request {
        let id = WorkspaceTerminalId::parse(&request.terminal).map_err(anyhow::Error::msg)?;
        let kind = request.kind.into();
        let reporter = agent.admission.admit(id, kind)?;
        *terminal.agent.lock_or_recover() = Some(reporter);
        let prepared = match (locator, launch_overrides) {
            (Some(locator), Some(overrides)) => PreparedAgent::restore_cancellable_with_overrides(
                &TerminalAgentRestore::new(kind).with_locator(Some(locator)),
                &helper,
                &root,
                overrides,
                &|| terminal.closing.load(Ordering::Acquire),
            ),
            (Some(locator), None) => PreparedAgent::restore_cancellable(
                &TerminalAgentRestore::new(kind).with_locator(Some(locator)),
                &helper,
                &root,
                &|| terminal.closing.load(Ordering::Acquire),
            ),
            (None, Some(overrides)) => PreparedAgent::prepare_in_cancellable_with_overrides(
                kind,
                &helper,
                &root,
                overrides,
                &|| terminal.closing.load(Ordering::Acquire),
            ),
            (None, None) => PreparedAgent::prepare_in_cancellable(kind, &helper, &root, &|| {
                terminal.closing.load(Ordering::Acquire)
            }),
        }
        .map_err(anyhow::Error::msg)?;
        Some(prepared)
    } else {
        None
    };
    if terminal.closing.load(Ordering::Acquire) {
        return Ok(None);
    }
    let Some(prepared) = prepared else {
        let shell = default_shell_command(integration.as_ref());
        return shell_launch_spec(terminal, root, size, agent, integration, shell).map(Some);
    };
    Ok(Some(LaunchSpec {
        program: prepared.executable().as_os_str().to_owned(),
        args: prepared.arguments().to_vec(),
        extra_env: prepared.environment().to_vec(),
        root,
        size,
        prepared: Some(prepared),
        integration: None,
        observer: None,
    }))
}

fn shell_launch_spec(
    terminal: &Terminal,
    root: PathBuf,
    size: WirePtySize,
    agent: AgentLaunch,
    integration: Option<ShellIntegration>,
    (program, args, extra_env): (OsString, Vec<OsString>, Vec<(OsString, OsString)>),
) -> anyhow::Result<LaunchSpec> {
    let id = terminal
        .identity
        .as_deref()
        .map(WorkspaceTerminalId::parse)
        .transpose()
        .map_err(anyhow::Error::msg)?
        .unwrap_or_default();
    Ok(LaunchSpec {
        program,
        args,
        extra_env,
        root,
        size,
        prepared: None,
        integration,
        observer: Some(foreground::Observer::new(agent.admission, id)),
    })
}

fn default_shell_command(
    integration: Option<&ShellIntegration>,
) -> (OsString, Vec<OsString>, Vec<(OsString, OsString)>) {
    #[cfg(unix)]
    {
        let shell = std::env::var_os("SHELL")
            .filter(|s| Path::new(s).is_absolute())
            .unwrap_or_else(|| "/bin/sh".into());
        match integration.and_then(|i| i.configure(Path::new(&shell)).ok()) {
            Some((arguments, environment)) => (shell, arguments, environment),
            None => (shell, vec!["-l".into()], Vec::new()),
        }
    }
    #[cfg(windows)]
    {
        let _ = integration;
        let shell = std::env::var_os("COMSPEC")
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "cmd.exe".into());
        (shell, Vec::new(), Vec::new())
    }
}

async fn spawn_pty(terminal: &Terminal, spec: LaunchSpec) -> anyhow::Result<Option<Prepared>> {
    if terminal.closing.load(Ordering::Acquire) {
        return Ok(None);
    }
    let resume = if terminal.resume_record.is_some() {
        resume_osc::Token::generate()
    } else {
        None
    };
    let mut config = PtyConfig::builder()
        .working_directory(&spec.root)
        .window_size(spec.size.columns, spec.size.rows)
        .env("TERM", "xterm-256color")
        .env("COLORTERM", "truecolor")
        .env("TERM_PROGRAM", "ghostty")
        .env_remove("TERM_PROGRAM_VERSION")
        .env_remove("GHOSTTY_RESOURCES_DIR");
    for (name, value) in &spec.extra_env {
        config = config.env(name, value);
    }
    if let Some(token) = &resume {
        config = config.env("OSC7577_TOKEN", token.as_str());
    } else {
        config = config.env_remove("OSC7577_TOKEN");
    }
    let config = config.build();
    let (master, child) = NativePtySystem::spawn(&spec.program, &spec.args, &config).await?;
    if spec.size.pixel_width > 0 || spec.size.pixel_height > 0 {
        let _ = master.resize(window_size(spec.size));
    }
    let process = rust_pty::PtyChild::pid(&child);
    if process == 0 {
        return Err(anyhow::anyhow!("PTY child has no process identity"));
    }
    let child = Child {
        inner: child,
        process: Some(process),
        #[cfg(unix)]
        foreground: None,
    };
    terminal.output.lock_or_recover().status = WirePtyStatus::Running;
    terminal.output_changed();
    if let Some(reporter) = terminal.agent.lock_or_recover().as_ref() {
        reporter.observe(TerminalAgentObservation::Started);
        if spec.prepared.as_ref().is_some_and(|p| !p.supported()) {
            reporter.observe(TerminalAgentObservation::Unsupported);
        }
    }
    Ok(Some(Prepared {
        master,
        child,
        process,
        resume,
        root: spec.root,
        prepared: spec.prepared,
        integration: spec.integration,
        observer: spec.observer,
    }))
}

/// One live terminal process backed by `rust-pty`.
struct Prepared {
    master: <NativePtySystem as PtySystem>::Master,
    child: Child,
    process: u32,
    resume: Option<resume_osc::Token>,
    root: PathBuf,
    prepared: Option<PreparedAgent>,
    integration: Option<ShellIntegration>,
    observer: Option<foreground::Observer>,
}

/// Async full-duplex PTY driver: `master` is polled directly via `AsyncRead` +
/// `AsyncWrite`, while `mpsc`/`watch` deliver bounded inputs and shutdown wakes.
async fn drive(
    terminal: &Terminal,
    prepared: Prepared,
    mut receive: mpsc::Receiver<Input>,
    mut close_rx: watch::Receiver<bool>,
) -> anyhow::Result<u32> {
    let Prepared {
        mut master,
        mut child,
        process,
        resume,
        root,
        mut prepared,
        integration,
        observer: mut foreground_observer,
    } = prepared;
    // The resume record only exists for a profiled launch, so its kind is known.
    let request_kind = terminal
        .launch
        .as_ref()
        .map_or(TerminalAgentKind::Pi, |launch| launch.kind.into());
    #[cfg(unix)]
    let mut sigchld = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::child()).ok();
    let mut observer_failed = false;
    let mut pending = input::Pending::default();
    let mut live_osc = live_osc::LiveOsc::default();
    let mut published = Vec::new();
    let mut previous_resume_time = 0;
    let mut resume_update: Option<resume_osc::Update> = None;
    let mut tried_locator = None;
    let mut persisted_locator = None;
    let mut stopping = None;
    let mut escalated = false;
    #[cfg(unix)]
    let mut foreground = None;
    let mut exited = None;
    let mut eof = false;
    // Set when the last read poll returned `Pending`, which the exit grace period keys on.
    let mut drained = false;
    loop {
        if !observer_failed && let Some(prepared) = &mut prepared {
            match std::panic::catch_unwind(AssertUnwindSafe(|| prepared.drain())) {
                Ok(events) => {
                    let reporter = terminal.agent.lock_or_recover().clone();
                    if let Some(reporter) = reporter {
                        for event in events {
                            if matches!(event, TerminalAgentObservation::StartFailed) {
                                terminal.close();
                            }
                            reporter.observe(event);
                        }
                    }
                }
                Err(_) => {
                    observer_failed = true;
                    terminal.close();
                    if let Some(reporter) = terminal.agent.lock_or_recover().as_ref() {
                        reporter.observe(TerminalAgentObservation::StartFailed);
                    }
                }
            }
        }
        if !terminal.closing.load(Ordering::Acquire)
            && let Some(record) = terminal.resume_record.as_ref()
            && (resume_update.is_some() || persisted_locator.is_some())
        {
            let locator = terminal
                .agent
                .lock_or_recover()
                .as_ref()
                .and_then(|reporter| reporter.snapshot().resume_locator.clone());
            if resume_update
                .as_ref()
                .is_some_and(|update| update.expired())
            {
                resume_update = None;
            }
            if let Some(update) = resume_update.take() {
                // Only Pi restores through its adapter locator; other products
                // store the validated protocol command directly.
                let needs_locator =
                    update.selection.is_some() && request_kind == TerminalAgentKind::Pi;
                if needs_locator && (locator.is_none() || locator == tried_locator) {
                    // The native observer and the OSC can arrive in either order.
                    resume_update = Some(update);
                } else {
                    tried_locator = locator.clone();
                    let record = record.clone();
                    let root = root.clone();
                    let (saved, update, locator) = tokio::task::spawn_blocking(move || {
                        let saved =
                            record.apply(&update, locator.as_deref(), request_kind, &root)?;
                        anyhow::Ok((saved, update, locator))
                    })
                    .await??;
                    persisted_locator = if saved { locator } else { None };
                    if !saved && needs_locator {
                        resume_update = Some(update);
                    }
                }
            }
            let selection_changed = persisted_locator.as_ref().is_some_and(|saved| {
                terminal
                    .agent
                    .lock_or_recover()
                    .as_ref()
                    .is_some_and(|reporter| {
                        reporter.snapshot().resume_locator.as_ref() != Some(saved)
                    })
            });
            if selection_changed {
                let record = record.clone();
                tokio::task::spawn_blocking(move || record.clear()).await??;
                persisted_locator = None;
            }
        }
        #[cfg(unix)]
        let current_foreground = foreground_process_group(master.as_raw_fd());
        #[cfg(not(unix))]
        let current_foreground = None;
        #[cfg(unix)]
        {
            if foreground_observer.is_some()
                && current_foreground == i32::try_from(process).ok()
                && child
                    .foreground
                    .is_some_and(|group| Some(group) != current_foreground)
                && terminal
                    .output
                    .lock_or_recover()
                    .programs
                    .clear_foreground_agents()
            {
                terminal.output_changed();
            }
            child.foreground = current_foreground;
        }
        if !terminal.closing.load(Ordering::Acquire)
            && let Some(observer) = &mut foreground_observer
        {
            observer.poll(terminal, process, current_foreground, integration.as_ref());
        }
        if terminal.closing.load(Ordering::Acquire) && stopping.is_none() {
            let _ = close_rx.borrow_and_update();
            stopping = Some(Instant::now());
            pending.clear();
            #[cfg(unix)]
            {
                foreground = current_foreground;
                signal_groups(process, foreground, libc::SIGHUP);
            }
            #[cfg(not(unix))]
            {
                let _ = master.close();
                let _ = child.inner.signal(rust_pty::PtySignal::Hangup);
            }
        }
        if !escalated && stopping.is_some_and(|at| at.elapsed() >= Duration::from_millis(500)) {
            #[cfg(unix)]
            signal_groups(process, foreground, libc::SIGKILL);
            let _ = child.inner.kill();
            escalated = true;
        }
        if stopping.is_none()
            && let Some(size) = terminal.take_pending_resize()
        {
            master.resize(window_size(size))?;
        }
        for _ in 0..64 {
            // Keep the channel backpressured instead of consuming input that
            // cannot fit in the worker's independent 1 MiB pending byte budget.
            if pending.len() > INPUT_BYTES - WRITE_BYTES {
                break;
            }
            match receive.try_recv() {
                Ok(Input::Write(write)) if stopping.is_none() => pending.push(write),
                Ok(_) => {}
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => {
                    terminal.close();
                    break;
                }
            }
        }
        if exited.is_none()
            && let Some(status) = child.inner.try_wait()?
        {
            exited = Some((exit_code(status), Instant::now()));
        }
        if let Some((code, at)) = exited
            && (eof || (drained && at.elapsed() >= Duration::from_millis(100)))
        {
            published.clear();
            live_osc.flush_prefix(&mut published);
            if !published.is_empty() {
                terminal.output.lock_or_recover().append(&published);
                terminal.output_changed();
            }
            return Ok(code);
        }
        let read_enabled = !eof;
        let can_write = !pending.is_empty() && stopping.is_none();
        let accept_input = pending.len() <= INPUT_BYTES - WRITE_BYTES && stopping.is_none();
        let deadline = tokio::time::Instant::now() + Duration::from_millis(100);
        let io_fut = poll_fn(|cx| {
            let mut progressed = false;
            if read_enabled
                && !eof
                && poll_read_burst(&mut master, cx, &mut eof, &mut drained, |filled| {
                    published.clear();
                    let mut title_update = None;
                    let mut output = terminal.output.lock_or_recover();
                    live_osc.feed(filled, &mut published, |event| match event {
                        live_osc::Event::StatusQuery => {
                            let reply = live_osc::STATUS_REPLY;
                            if stopping.is_none() && pending.len() <= INPUT_BYTES - reply.len() {
                                pending.push(input::Write::new(reply.to_vec(), None));
                            }
                        }
                        live_osc::Event::StatusReport(body) => output.programs.update(body),
                        live_osc::Event::ShellPrompt => output.programs.foreground_ended(),
                        live_osc::Event::Reset => output.programs.reset(),
                        live_osc::Event::WindowTitle(body) => {
                            let decoded = String::from_utf8_lossy(body);
                            let sanitized = morino_domain::workspace::sanitize_osc_title(&decoded);
                            if sanitized.is_empty() {
                                if output.last_title.take().is_some() {
                                    title_update = Some(String::new());
                                }
                            } else {
                                let stripped =
                                    morino_domain::workspace::strip_osc_title_activity_prefix(
                                        &sanitized,
                                    );
                                if !stripped.is_empty()
                                    && output.last_title.as_deref() != Some(stripped)
                                {
                                    output.last_title = Some(stripped.to_owned());
                                    title_update = Some(stripped.to_owned());
                                }
                            }
                        }
                        live_osc::Event::ResumeReport(body) => {
                            if stopping.is_none()
                                && exited.is_none()
                                && !terminal.closing.load(Ordering::Acquire)
                                && let Some(update) = resume.as_ref().and_then(|token| {
                                    token.verify(
                                        body,
                                        process,
                                        resume_osc::unix_seconds(),
                                        previous_resume_time,
                                    )
                                })
                            {
                                previous_resume_time = update.time;
                                tried_locator = None;
                                resume_update = Some(update);
                            }
                        }
                    });
                    output.append(&published);
                    drop(output);
                    if let Some(title) = title_update
                        && let Some(surface) = &terminal.surface
                        && let Some(raw_id) = &terminal.identity
                        && let Ok(term_id) = WorkspaceTerminalId::parse(raw_id)
                    {
                        surface.on_terminal_title(&terminal.workspace, &term_id, title);
                    }
                    terminal.output_changed();
                })?
            {
                progressed = true;
            }
            if can_write
                && !pending.is_empty()
                && poll_write_pending(&mut master, cx, &mut pending)?
            {
                progressed = true;
            }
            if progressed {
                Poll::Ready(Ok::<(), anyhow::Error>(()))
            } else {
                Poll::Pending
            }
        });
        #[cfg(unix)]
        let child_sig = wait_child_signal(sigchld.as_mut());
        #[cfg(not(unix))]
        let child_sig = std::future::pending::<()>();
        tokio::select! {
            result = io_fut, if read_enabled || can_write => result?,
            message = receive.recv(), if accept_input => {
                match message {
                    Some(Input::Write(write)) => pending.push(write),
                    None => terminal.close(),
                }
            }
            () = terminal.resize_notify.notified(), if stopping.is_none() => {}
            changed = close_rx.changed(), if stopping.is_none() => {
                if changed.is_err() {
                    terminal.close();
                }
            }
            () = child_sig => {}
            () = tokio::time::sleep_until(deadline) => {}
        }
    }
}

/// Read one bounded burst from `rust-pty`'s `AsyncRead` master.
/// Using a 16 KiB buffer guarantees `WindowsPtyMaster` (>= 4 KiB) never truncates.
fn poll_read_burst<M: PtyMaster>(
    master: &mut M,
    cx: &mut Context<'_>,
    eof: &mut bool,
    drained: &mut bool,
    mut on_bytes: impl FnMut(&[u8]),
) -> anyhow::Result<bool> {
    let mut bytes = [0u8; 16 << 10];
    let mut progressed = false;
    for _ in 0..16 {
        let mut buf = ReadBuf::new(&mut bytes);
        match Pin::new(&mut *master).poll_read(cx, &mut buf) {
            Poll::Ready(Ok(())) => {
                let filled = buf.filled();
                if filled.is_empty() {
                    *eof = true;
                    return Ok(true);
                }
                on_bytes(filled);
                *drained = false;
                progressed = true;
            }
            Poll::Ready(Err(error)) if is_pty_eof_error(&error) => {
                *eof = true;
                return Ok(true);
            }
            Poll::Ready(Err(error)) => return Err(error.into()),
            Poll::Pending => {
                *drained = true;
                break;
            }
        }
    }
    Ok(progressed)
}

/// Write the front of the bounded FIFO once, preserving original boundaries.
fn poll_write_pending<M: PtyMaster>(
    master: &mut M,
    cx: &mut Context<'_>,
    pending: &mut input::Pending,
) -> anyhow::Result<bool> {
    match Pin::new(master).poll_write(cx, pending.front()) {
        Poll::Ready(Ok(0)) => {
            Err(std::io::Error::new(ErrorKind::BrokenPipe, "PTY write closed").into())
        }
        Poll::Ready(Ok(n)) => {
            pending.advance(n);
            Ok(true)
        }
        Poll::Ready(Err(error)) if error.kind() == ErrorKind::Interrupted => Ok(true),
        Poll::Ready(Err(error)) if error.kind() == ErrorKind::WouldBlock => Ok(false),
        Poll::Ready(Err(error)) => Err(error.into()),
        Poll::Pending => Ok(false),
    }
}

fn is_pty_eof_error(error: &std::io::Error) -> bool {
    #[cfg(unix)]
    if error.raw_os_error() == Some(libc::EIO) {
        return true;
    }
    let _ = error;
    false
}

#[cfg(unix)]
async fn wait_child_signal(sigchld: Option<&mut tokio::signal::unix::Signal>) {
    match sigchld {
        Some(signal) => {
            let _ = signal.recv().await;
        }
        None => tokio::time::sleep(Duration::from_millis(20)).await,
    }
}

pub fn answer(
    state: &DaemonState,
    origin: u64,
    request: &OperationRequest,
) -> morino_protocol::Outcome {
    let result = (|| -> Result<Value, WireBackendError> {
        if request.name.as_str() == OPERATION_PTY_LIST {
            let body: WirePtyListRequest =
                serde_json::from_value(request.arguments.clone()).map_err(io_failure)?;
            schema(body.schema)?;
            let workspace = body.workspace.to_api()?;
            let service = state.handle(origin, &workspace)?.identity();
            return serde_json::to_value(state.pty.list(&workspace, &service)?).map_err(io_failure);
        }
        if request.name.as_str() == OPERATION_PTY_STAGE_IMAGE {
            let body: WirePtyStageImage =
                serde_json::from_value(request.arguments.clone()).map_err(io_failure)?;
            schema(body.schema)?;
            let workspace = body.workspace.to_api()?;
            state.handle(origin, &workspace)?;
            let path = stage_image_file(&body.mime_type, &body.bytes_base64)?;
            return serde_json::to_value(WirePtyStagedImage {
                schema: WIRE_SCHEMA_VERSION,
                path: WirePath::from_path(&path)?,
            })
            .map_err(io_failure);
        }
        if request.name.as_str() == OPERATION_PTY_LOOKUP {
            let body: WirePtyLookup =
                serde_json::from_value(request.arguments.clone()).map_err(io_failure)?;
            schema(body.schema)?;
            let workspace = body.workspace.to_api()?;
            let service = state.handle(origin, &workspace)?.identity();
            return serde_json::to_value(state.pty.lookup_for_origin(
                &workspace,
                &service,
                &body.terminal,
                body.agent,
                Some(origin),
            )?)
            .map_err(io_failure);
        }
        let resume_only = request.name.as_str() == OPERATION_PTY_RESUME;
        if resume_only || request.name.as_str() == OPERATION_PTY_OPEN {
            let body: WirePtyOpen =
                serde_json::from_value(request.arguments.clone()).map_err(io_failure)?;
            schema(body.schema)?;
            if resume_only
                && !body.agent.as_ref().is_some_and(|agent| {
                    body.terminal.as_deref() == Some(&agent.terminal) && agent.restore.is_none()
                })
            {
                return Err(WireBackendError::invalid(
                    "PTY resume requires a saved Pi terminal identity",
                ));
            }
            let workspace = body.workspace.to_api()?;
            state.handle(origin, &workspace)?;
            // Resolve only the pre-effect registry read under bounded Busy
            // observation. Never retry an admitted PTY open/spawn.
            let root = state.file_workspace_root(&workspace)?;
            let mapping = state.open_pty(
                origin,
                workspace.clone(),
                root,
                body.size,
                body.terminal,
                (body.agent, resume_only),
            )?;
            return serde_json::to_value(mapping).map_err(io_failure);
        }
        let target: WirePtyTarget = if request.name.as_str() == OPERATION_PTY_READ
            || request.name.as_str() == OPERATION_PTY_WRITE
            || request.name.as_str() == OPERATION_PTY_RESIZE
            || request.name.as_str() == OPERATION_PTY_FOCUS
        {
            serde_json::from_value(
                request
                    .arguments
                    .get("target")
                    .cloned()
                    .ok_or_else(|| WireBackendError::invalid("PTY target missing"))?,
            )
            .map_err(io_failure)?
        } else {
            serde_json::from_value(request.arguments.clone()).map_err(io_failure)?
        };
        schema(target.schema)?;
        let workspace = target.workspace.to_api()?;
        let service = state.handle(origin, &workspace)?.identity();
        match request.name.as_str() {
            OPERATION_PTY_MAPPING => serde_json::to_value(state.pty.mapping_for_origin(
                &workspace,
                &service,
                target.terminal,
                Some(origin),
            )?)
            .map_err(io_failure),
            OPERATION_PTY_READ => {
                let body: WirePtyRead =
                    serde_json::from_value(request.arguments.clone()).map_err(io_failure)?;
                serde_json::to_value(state.pty.read_for_origin(
                    &workspace,
                    &service,
                    target.terminal,
                    body.cursor,
                    Some(origin),
                )?)
                .map_err(io_failure)
            }
            OPERATION_PTY_WRITE => {
                let body: WirePtyWrite =
                    serde_json::from_value(request.arguments.clone()).map_err(io_failure)?;
                state.pty.write_for_origin(
                    &workspace,
                    &service,
                    target.terminal,
                    body.bytes,
                    Some(origin),
                )?;
                Ok(Value::Null)
            }
            OPERATION_PTY_RESIZE => {
                let body: WirePtyResize =
                    serde_json::from_value(request.arguments.clone()).map_err(io_failure)?;
                state.pty.resize_for_origin(
                    &workspace,
                    &service,
                    target.terminal,
                    Some(origin),
                    body.size,
                )?;
                Ok(Value::Null)
            }
            OPERATION_PTY_FOCUS => {
                let body: WirePtyFocus =
                    serde_json::from_value(request.arguments.clone()).map_err(io_failure)?;
                state.pty.focus_for_origin(
                    &workspace,
                    &service,
                    target.terminal,
                    origin,
                    body.size,
                )?;
                Ok(Value::Null)
            }
            OPERATION_PTY_CLOSE => {
                state.pty.close(&workspace, &service, target.terminal)?;
                Ok(Value::Null)
            }
            _ => Err(failure(WireErrorCode::Unsupported, "unknown PTY operation")),
        }
    })();
    match result {
        Ok(value) => crate::ipc::outcome::completed(&value),
        Err(error) => crate::ipc::outcome::failed(error),
    }
}
fn schema(value: u32) -> Result<(), WireBackendError> {
    if morino_wire::schema_is_supported(value) {
        Ok(())
    } else {
        Err(WireBackendError::invalid("PTY schema mismatch"))
    }
}

fn image_extension_for_mime(mime: &str) -> Option<&'static str> {
    match mime.trim().to_ascii_lowercase().as_str() {
        "image/png" => Some("png"),
        "image/jpeg" | "image/jpg" => Some("jpg"),
        "image/webp" => Some("webp"),
        "image/gif" => Some("gif"),
        "image/bmp" => Some("bmp"),
        _ => None,
    }
}

fn stage_image_file(mime_type: &str, bytes_base64: &str) -> Result<PathBuf, WireBackendError> {
    use base64::Engine as _;
    let extension = image_extension_for_mime(mime_type)
        .ok_or_else(|| WireBackendError::invalid("unsupported image MIME type"))?;
    let max_b64 = MAX_PTY_STAGED_IMAGE_BYTES.div_ceil(3) * 4 + 4;
    if bytes_base64.is_empty() || bytes_base64.len() > max_b64 {
        return Err(WireBackendError::invalid(
            "invalid staged image payload size",
        ));
    }
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(bytes_base64)
        .map_err(|_| WireBackendError::invalid("invalid base64 image payload"))?;
    if bytes.is_empty() || bytes.len() > MAX_PTY_STAGED_IMAGE_BYTES {
        return Err(WireBackendError::invalid(
            "invalid staged image byte length",
        ));
    }
    let dir = std::env::temp_dir().join("morino-terminal-images");
    write_staged_image(&dir, extension, &bytes)
}

fn write_staged_image(
    directory: &Path,
    extension: &str,
    bytes: &[u8],
) -> Result<PathBuf, WireBackendError> {
    use std::io::Write as _;
    static NEXT_SEQ: AtomicU64 = AtomicU64::new(0);
    std::fs::create_dir_all(directory).map_err(io_failure)?;
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(io_failure)?
        .as_millis();
    let seq = NEXT_SEQ.fetch_add(1, Ordering::Relaxed) % 10_000;
    let path = directory.join(format!("paste-{stamp:013}-{seq:04}.{extension}"));
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&path)
        .map_err(io_failure)?;
    file.write_all(bytes).map_err(io_failure)?;
    prune_staged_images(directory, 16);
    Ok(path)
}

fn prune_staged_images(directory: &Path, keep: usize) {
    let Ok(entries) = std::fs::read_dir(directory) else {
        return;
    };
    let mut pastes: Vec<PathBuf> = entries
        .filter_map(Result::ok)
        .filter(|entry| {
            entry
                .file_name()
                .to_str()
                .is_some_and(|name| name.starts_with("paste-"))
        })
        .map(|entry| entry.path())
        .collect();
    if pastes.len() <= keep {
        return;
    }
    pastes.sort();
    let stale = pastes.len() - keep;
    for path in pastes.into_iter().take(stale) {
        if let Err(error) = std::fs::remove_file(&path)
            && error.kind() != ErrorKind::NotFound
        {
            return;
        }
    }
}

#[cfg(test)]
#[path = "../../tests/support/pty_fixture.rs"]
mod fixture;
#[cfg(test)]
mod tests;
