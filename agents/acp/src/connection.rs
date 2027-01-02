use std::{
    error::Error,
    fmt::{Debug, Display, Formatter},
    path::PathBuf,
    sync::{
        Arc, Condvar, Mutex, OnceLock,
        atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering},
        mpsc,
    },
    time::{Duration, Instant},
};

use agent_client_protocol::{
    AcpAgentConfig,
    schema::ProtocolVersion,
    v1::schema::{
        ContentBlock, ContentChunk, InitializeResponse, NewSessionResponse, PromptResponse,
        SessionConfigId, SessionConfigOptionValue, SessionId, SessionModeId, SessionNotification,
        SessionUpdate, SetSessionConfigOptionResponse,
    },
};
use morino_agent_protocol::process_host::ProcessHost;
use morino_domain::session::{
    permission::{PermissionConsumer, PermissionRequest},
    prompt::{PromptContentBudget, PromptInputPolicy},
};
use tokio::{
    runtime::{Builder, Handle, Runtime},
    sync::Notify,
    task::JoinHandle,
};

use crate::{
    driver::{self, Command, Shared, StartupFailureKind},
    permissions::CAPACITY,
    storage::ReplayCapture,
};

pub(crate) const EVENT_CAPACITY: usize = 128;
pub(crate) const EVENT_BYTES: usize = 8 * 1024 * 1024;
pub(crate) const COALESCE_UPDATE_BYTES: usize = 1024 * 1024;
pub(crate) const MAX_PROMPT_BYTES: usize = 16 * 1024 * 1024;
pub(crate) const MAX_IN_FLIGHT_PROMPTS: usize = 8;

#[derive(Clone)]
#[non_exhaustive]
pub struct SessionOptions {
    pub workspace: PathBuf,
    pub resume: Option<SessionId>,
    pub startup_timeout: Duration,
    pub permission_consumer: PermissionConsumer,
    pub mcp_servers: Vec<morino_agent_protocol::BuiltinMcpServer>,
    pub(crate) history_scope: Option<String>,
    pub(crate) process_host: Option<Arc<dyn ProcessHost>>,
    pub(crate) agent_key: Option<String>,
    pub(crate) session_id: Option<String>,
}

impl Debug for SessionOptions {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("SessionOptions")
            .field("workspace", &self.workspace)
            .field("resume", &self.resume)
            .field("startup_timeout", &self.startup_timeout)
            .field("permission_consumer", &self.permission_consumer)
            .field("mcp_servers", &self.mcp_servers.len())
            .field("history_scope", &self.history_scope)
            .field("supervised", &self.process_host.is_some())
            .field("agent_key", &self.agent_key)
            .finish()
    }
}

impl SessionOptions {
    pub fn new(workspace: impl Into<PathBuf>) -> Self {
        Self {
            workspace: workspace.into(),
            resume: None,
            startup_timeout: Duration::from_secs(45),
            permission_consumer: Default::default(),
            mcp_servers: Vec::new(),
            history_scope: None,
            process_host: None,
            agent_key: None,
            session_id: None,
        }
    }

    pub fn with_process_host(
        mut self,
        process_host: Arc<dyn ProcessHost>,
        agent_key: impl Into<String>,
        session_id: impl Into<String>,
    ) -> Self {
        self.process_host = Some(process_host);
        self.agent_key = Some(agent_key.into());
        self.session_id = Some(session_id.into());
        self
    }

    pub fn with_permission_consumer(mut self, consumer: PermissionConsumer) -> Self {
        self.permission_consumer = consumer;
        self
    }

    pub fn with_mcp_servers(
        mut self,
        mcp_servers: Vec<morino_agent_protocol::BuiltinMcpServer>,
    ) -> Self {
        self.mcp_servers = mcp_servers;
        self
    }

    pub fn resuming(mut self, session: SessionId) -> Self {
        self.resume = Some(session);
        self
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ConnectionError {
    InvalidWorkspace,
    StartupTimeout,
    Busy,
    Backpressure,
    PromptTooLarge,
    ImagesUnsupported,
    Closed,
    ShutdownTimeout,
    Transport(String),
}

impl Display for ConnectionError {
    fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
        write!(f, "{self:?}")
    }
}
impl Error for ConnectionError {}

/// A configuration failure whose remote effect may not be knowable. Only
/// explicit protocol refusal codes are classified as rejected; transport and
/// decoding errors must never authorize automatic setter replay.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum ConfigurationError {
    Rejected { code: i32, message: String },
    Unknown { message: String },
}

#[derive(Debug)]
pub enum Event {
    SessionStarted(Box<NewSessionResponse>),
    Update(Box<SessionNotification>),
    ConfigurationFinished {
        id: u64,
        result: Result<SetSessionConfigOptionResponse, ConfigurationError>,
    },
    ModeFinished {
        id: u64,
        mode: SessionModeId,
        result: Result<(), ConfigurationError>,
    },
    PromptFinished {
        id: u64,
        result: Result<PromptResponse, String>,
    },
    PermissionDenied {
        session: SessionId,
    },
    PermissionRequested(PermissionRequest),
    /// A v1 peer can introduce a tool only through request_permission.
    AutoApprovedTool {
        id: String,
        title: Option<String>,
    },
    PermissionSettled {
        request: String,
        timed_out: bool,
    },
    PermissionDecisionFinished {
        id: u64,
        accepted: bool,
    },
    ForeignSession {
        session: SessionId,
    },
    SubagentsChanged,
    Closed(Result<(), String>),
}

pub(crate) struct Queued {
    pub event: Event,
    pub bytes: usize,
    pub order: u64,
}

pub type EventWake = Arc<dyn Fn() + Send + Sync>;

pub(crate) struct Terminal {
    pub result: Result<(), String>,
    pub pending: Vec<u64>,
    pub configuration: u64,
}

/// One owned ACP process and one exact remote session. The official SDK owns
/// framing, request correlation and process-group teardown. This connection
/// does not translate an existing native Codex session into an ACP session.
pub struct AcpConnection {
    session_id: SessionId,
    protocol_version: ProtocolVersion,
    initialized: InitializeResponse,
    session_response: NewSessionResponse,
    resumed_without_replay: bool,
    adopted_live_process: bool,
    startup_history: Mutex<ReplayCapture>,
    subagents: Arc<Mutex<crate::v2::subagents::V2SubagentTracker>>,
    subagents_notified: Arc<AtomicBool>,
    commands: async_channel::Sender<Command>,
    cancel: async_channel::Sender<()>,
    cancel_requested: Arc<AtomicU64>,
    stop: async_channel::Sender<()>,
    events: async_channel::Receiver<Queued>,
    permission_terminal: Arc<Mutex<Vec<Queued>>>,
    permission_slots: Arc<AtomicUsize>,
    decision_slots: Arc<AtomicUsize>,
    event_lock: Arc<Mutex<()>>,
    closed: Arc<Mutex<Option<Terminal>>>,
    bytes: Arc<AtomicUsize>,
    pending: Arc<AtomicU64>,
    in_flight_prompts: Arc<Mutex<Vec<u64>>>,
    configuration: Arc<AtomicU64>,
    auto_approve: Arc<AtomicBool>,
    space_notify: Arc<Notify>,
    prompt_custody: AtomicUsize,
    configuration_custody: AtomicBool,
    wake: Arc<Mutex<Option<EventWake>>>,
    sequence: AtomicU64,
    finished: mpsc::Receiver<()>,
    worker: Option<AsyncTaskHandle>,
    physical_exit: Arc<Mutex<Option<Option<i32>>>>,
    backpressure_exceeded: Arc<AtomicBool>,
}

struct AsyncTaskHandle {
    handle: JoinHandle<()>,
    done: Arc<(Mutex<bool>, Condvar)>,
}

impl AsyncTaskHandle {
    fn join(self) {
        let guard = self.done.0.lock().unwrap_or_else(|e| e.into_inner());
        drop(
            self.done
                .1
                .wait_while(guard, |done| !*done && !self.handle.is_finished())
                .unwrap_or_else(|e| e.into_inner()),
        );
    }
}

pub(crate) fn standalone_runtime() -> &'static Handle {
    static RUNTIME: OnceLock<Runtime> = OnceLock::new();
    RUNTIME
        .get_or_init(|| {
            Builder::new_multi_thread()
                .worker_threads(1)
                .thread_name("morino-acp-tasks")
                .enable_all()
                .build()
                .expect("morino-acp Tokio runtime must start")
        })
        .handle()
}

impl AcpConnection {
    pub fn connect(
        config: AcpAgentConfig,
        options: SessionOptions,
    ) -> Result<Self, ConnectionError> {
        Self::connect_on(config, options, standalone_runtime())
    }

    pub fn connect_on(
        config: AcpAgentConfig,
        options: SessionOptions,
        runtime: &Handle,
    ) -> Result<Self, ConnectionError> {
        Self::connect_on_classified(config, options, runtime).map_err(|(error, _)| error)
    }

    pub(crate) fn connect_on_classified(
        config: AcpAgentConfig,
        options: SessionOptions,
        runtime: &Handle,
    ) -> Result<Self, (ConnectionError, StartupFailureKind)> {
        if !options.workspace.is_absolute() || !options.workspace.is_dir() {
            return Err((
                ConnectionError::InvalidWorkspace,
                StartupFailureKind::ResumeFailed,
            ));
        }
        let (commands, requests) = async_channel::bounded(16);
        let (cancel, cancelling) = async_channel::bounded(1);
        let cancel_requested = Arc::new(AtomicU64::new(0));
        let (events_tx, events) = async_channel::bounded(EVENT_CAPACITY);
        let (stop, stopping) = async_channel::bounded(1);
        let (fatal_tx, fatal_rx) = async_channel::bounded(1);
        let (ready_tx, ready_rx) = mpsc::sync_channel(1);
        let (finished_tx, finished) = mpsc::sync_channel(1);
        let closed = Arc::new(Mutex::new(None));
        let bytes = Arc::new(AtomicUsize::new(0));
        let pending = Arc::new(AtomicU64::new(0));
        let in_flight_prompts = Arc::new(Mutex::new(Vec::new()));
        let configuration = Arc::new(AtomicU64::new(0));
        let wake = Arc::new(Mutex::new(None));
        let physical_exit = Arc::new(Mutex::new(None));
        let backpressure_exceeded = Arc::new(AtomicBool::new(false));
        let permission_terminal = Arc::new(Mutex::new(Vec::new()));
        let permission_slots = Arc::new(AtomicUsize::new(0));
        let subagents = Arc::new(Mutex::new(
            crate::v2::subagents::V2SubagentTracker::default(),
        ));
        let subagents_notified = Arc::new(AtomicBool::new(false));
        let decision_slots = Arc::new(AtomicUsize::new(0));
        let event_lock = Arc::new(Mutex::new(()));
        let auto_approve = Arc::new(AtomicBool::new(false));
        let space_notify = Arc::new(Notify::new());
        let shared = Shared {
            events: events_tx,
            bytes: bytes.clone(),
            pending: pending.clone(),
            in_flight_prompts: in_flight_prompts.clone(),
            configuration: configuration.clone(),
            wake: wake.clone(),
            fatal: fatal_tx,
            failed: Arc::new(AtomicBool::new(false)),
            backpressure_exceeded: backpressure_exceeded.clone(),
            auto_approve: auto_approve.clone(),
            physical_exit: physical_exit.clone(),
            permission_terminal: permission_terminal.clone(),
            permission_slots: permission_slots.clone(),
            subagents: subagents.clone(),
            subagents_notified: subagents_notified.clone(),
            order: Arc::new(AtomicU64::new(1)),
            event_lock: event_lock.clone(),
            cancel_requested: cancel_requested.clone(),
            space_notify: space_notify.clone(),
        };
        let terminal = closed.clone();
        let exiting = shared.clone();
        let timeout = options.startup_timeout;
        let is_resuming = options.resume.is_some();
        let startup_activity_ms = Arc::new(AtomicU64::new(0));
        let started_at = Instant::now();
        let driver_activity_ms = Arc::clone(&startup_activity_ms);
        let done = Arc::new((Mutex::new(false), Condvar::new()));
        let task_done = Arc::clone(&done);
        let handle = runtime.spawn(async move {
            let mut cleanup = DriverCleanup {
                terminal,
                exiting: exiting.clone(),
                finished_tx: Some(finished_tx),
                done: task_done,
                result: None,
            };
            let result = driver::run(
                config,
                options,
                driver::DriverChannels {
                    requests,
                    cancelling,
                    stopping,
                    fatal: fatal_rx,
                    ready: ready_tx,
                    shared,
                    startup_activity_ms: driver_activity_ms,
                    started_at,
                },
            )
            .await;
            cleanup.result = Some(result);
        });
        let worker = AsyncTaskHandle { handle, done };
        let outcome = if !is_resuming {
            ready_rx.recv_timeout(timeout)
        } else {
            let hard_ceiling = if timeout < Duration::from_secs(5) {
                timeout.saturating_mul(4)
            } else {
                timeout.saturating_mul(4).max(Duration::from_secs(180))
            };
            let hard_deadline = started_at + hard_ceiling;
            loop {
                let last_ms = startup_activity_ms.load(Ordering::Acquire);
                let idle_deadline = started_at + Duration::from_millis(last_ms) + timeout;
                let effective_deadline = idle_deadline.min(hard_deadline);
                let wait = effective_deadline.saturating_duration_since(Instant::now());
                match ready_rx.recv_timeout(wait) {
                    Err(mpsc::RecvTimeoutError::Timeout) => {
                        let updated_ms = startup_activity_ms.load(Ordering::Acquire);
                        let updated_deadline =
                            (started_at + Duration::from_millis(updated_ms) + timeout)
                                .min(hard_deadline);
                        if updated_ms > last_ms && Instant::now() < updated_deadline {
                            continue;
                        }
                        break Err(mpsc::RecvTimeoutError::Timeout);
                    }
                    other => break other,
                }
            }
        };
        match outcome {
            Ok(Ok((
                initialized,
                session_response,
                history,
                resumed_without_replay,
                adopted_live_process,
                protocol_version,
            ))) => Ok(Self {
                session_id: session_response.session_id.clone(),
                protocol_version,
                initialized,
                session_response,
                resumed_without_replay,
                adopted_live_process,
                startup_history: Mutex::new(history),
                subagents,
                subagents_notified,
                commands,
                cancel,
                cancel_requested,
                stop,
                events,
                permission_terminal,
                permission_slots,
                decision_slots,
                event_lock,
                closed,
                bytes,
                pending,
                in_flight_prompts,
                configuration,
                auto_approve,
                space_notify,
                prompt_custody: AtomicUsize::new(0),
                configuration_custody: AtomicBool::new(false),
                wake,
                sequence: AtomicU64::new(1),
                finished,
                worker: Some(worker),
                physical_exit,
                backpressure_exceeded,
            }),
            outcome => {
                let _ = stop.try_send(());
                if finished.recv_timeout(Duration::from_secs(2)).is_ok() {
                    worker.join();
                }
                match outcome {
                    Ok(Err(failure)) => {
                        Err((ConnectionError::Transport(failure.message), failure.kind))
                    }
                    Err(mpsc::RecvTimeoutError::Timeout) => Err((
                        ConnectionError::StartupTimeout,
                        StartupFailureKind::Transport,
                    )),
                    _ => Err((ConnectionError::Closed, StartupFailureKind::TransportClosed)),
                }
            }
        }
    }

    fn validate_prompt(&self, content: &[ContentBlock]) -> Result<(), ConnectionError> {
        if self.commands.is_closed() {
            return Err(ConnectionError::Closed);
        }
        if !self.input_policy().images
            && content
                .iter()
                .any(|block| matches!(block, ContentBlock::Image(_)))
        {
            return Err(ConnectionError::ImagesUnsupported);
        }
        let bytes = serde_json::to_vec(content)
            .map_err(|error| ConnectionError::Transport(error.to_string()))?
            .len();
        if bytes > MAX_PROMPT_BYTES {
            return Err(ConnectionError::PromptTooLarge);
        }
        Ok(())
    }

    fn push_prompt(&self, content: Vec<ContentBlock>) -> Result<u64, ConnectionError> {
        let id = {
            let mut in_flight = self
                .in_flight_prompts
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            let id = self.sequence.fetch_add(1, Ordering::Relaxed);
            in_flight.push(id);
            self.pending.store(id, Ordering::Release);
            id
        };
        if let Err(error) = self.commands.try_send(Command::Prompt { id, content }) {
            {
                let mut in_flight = self
                    .in_flight_prompts
                    .lock()
                    .unwrap_or_else(|e| e.into_inner());
                in_flight.retain(|&current| current != id);
                self.pending
                    .store(in_flight.last().copied().unwrap_or(0), Ordering::Release);
            }
            self.prompt_custody.fetch_sub(1, Ordering::AcqRel);
            return Err(if error.is_closed() {
                ConnectionError::Closed
            } else {
                ConnectionError::Backpressure
            });
        }
        Ok(id)
    }

    /// Accept one prompt. The returned id correlates its eventual PromptFinished.
    /// Standard ACP permits one active prompt per session; overlapping calls are refused.
    pub fn prompt(&self, content: Vec<ContentBlock>) -> Result<u64, ConnectionError> {
        self.validate_prompt(&content)?;
        if self
            .prompt_custody
            .compare_exchange(0, 1, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
        {
            return Err(ConnectionError::Busy);
        }
        self.push_prompt(content)
    }

    /// Accept an overlapping steering prompt while a turn is already active.
    /// Caller must ensure the underlying ACP product supports concurrent steering.
    pub fn steer_prompt(&self, content: Vec<ContentBlock>) -> Result<u64, ConnectionError> {
        self.validate_prompt(&content)?;
        match self
            .prompt_custody
            .try_update(Ordering::AcqRel, Ordering::Acquire, |count| {
                (count >= 1 && count < MAX_IN_FLIGHT_PROMPTS).then_some(count + 1)
            }) {
            Ok(_) => self.push_prompt(content),
            Err(0) => Err(ConnectionError::Busy),
            Err(_) => Err(ConnectionError::Backpressure),
        }
    }

    pub(crate) fn take_startup_history(&self) -> ReplayCapture {
        std::mem::take(
            &mut *self
                .startup_history
                .lock()
                .unwrap_or_else(|e| e.into_inner()),
        )
    }

    pub fn session_id(&self) -> &SessionId {
        &self.session_id
    }

    pub fn protocol_version(&self) -> ProtocolVersion {
        self.protocol_version
    }

    pub(crate) fn subagents_tracker(&self) -> &Arc<Mutex<crate::v2::subagents::V2SubagentTracker>> {
        &self.subagents
    }

    pub fn initialized(&self) -> &InitializeResponse {
        &self.initialized
    }

    pub(crate) fn resumed_without_replay(&self) -> bool {
        self.resumed_without_replay
    }

    pub(crate) fn adopted_live_process(&self) -> bool {
        self.adopted_live_process
    }

    /// Budget for the adapter's simple text/image content array, not the RPC
    /// envelope. Serializer parity is checked against the pinned SDK in tests.
    pub fn input_policy(&self) -> PromptInputPolicy {
        PromptInputPolicy::new(
            self.initialized
                .agent_capabilities
                .prompt_capabilities
                .image,
            Some(PromptContentBudget::new(MAX_PROMPT_BYTES, 27, 41)),
        )
    }

    /// Initial response only; subsequent authoritative configuration snapshots
    /// arrive in poll order, not through this immutable startup accessor.
    pub fn session_response(&self) -> &NewSessionResponse {
        &self.session_response
    }

    /// Accept one configuration mutation without blocking prompt cancellation.
    /// The returned ID owns exactly one eventual ConfigurationFinished event;
    /// acceptance is not evidence that the remote value has changed.
    pub fn set_config_option(
        &self,
        config_id: SessionConfigId,
        value: SessionConfigOptionValue,
    ) -> Result<u64, ConnectionError> {
        self.enqueue_configuration(|id| Command::SetConfiguration {
            id,
            config_id,
            value,
        })
    }

    pub fn set_mode(&self, mode: SessionModeId) -> Result<u64, ConnectionError> {
        self.enqueue_configuration(|id| Command::SetMode { id, mode })
    }

    pub fn set_auto_approve(&self, enabled: bool) -> Result<(), ConnectionError> {
        if self.commands.is_closed() {
            self.auto_approve.store(false, Ordering::Release);
            return Err(ConnectionError::Closed);
        }
        self.auto_approve.store(enabled, Ordering::Release);
        if enabled && let Err(error) = self.commands.try_send(Command::ApprovePendingPermissions) {
            return Err(if error.is_closed() {
                self.auto_approve.store(false, Ordering::Release);
                ConnectionError::Closed
            } else {
                ConnectionError::Backpressure
            });
        }
        Ok(())
    }

    fn enqueue_configuration(
        &self,
        command: impl FnOnce(u64) -> Command,
    ) -> Result<u64, ConnectionError> {
        if self.commands.is_closed() {
            return Err(ConnectionError::Closed);
        }
        if self.configuration_custody.swap(true, Ordering::AcqRel) {
            return Err(ConnectionError::Busy);
        }
        let id = self.sequence.fetch_add(1, Ordering::Relaxed);
        if self
            .configuration
            .compare_exchange(0, id, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
        {
            self.configuration_custody.store(false, Ordering::Release);
            return Err(ConnectionError::Busy);
        }
        if let Err(error) = self.commands.try_send(command(id)) {
            self.configuration.store(0, Ordering::Release);
            self.configuration_custody.store(false, Ordering::Release);
            return Err(if error.is_closed() {
                ConnectionError::Closed
            } else {
                ConnectionError::Backpressure
            });
        }
        Ok(id)
    }

    /// Some only after the owned direct child has been waited/reaped.
    pub fn physical_exit(&self) -> Option<Option<i32>> {
        *self.physical_exit.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// True if the transport closed due to bounded event/update backpressure.
    pub fn backpressure_exceeded(&self) -> bool {
        self.backpressure_exceeded.load(Ordering::Acquire)
    }

    pub(crate) fn producers_joined(&self) -> bool {
        self.worker.is_none()
    }

    pub fn is_closed(&self) -> bool {
        self.commands.is_closed()
    }

    /// Called only after an update or terminal evidence is drainable by poll.
    /// Registering a wake also announces evidence that arrived during startup.
    pub fn set_event_ready_wake(&self, wake: Option<EventWake>) {
        *self.wake.lock().unwrap_or_else(|e| e.into_inner()) = wake.clone();
        if (!self.events.is_empty()
            || !self
                .permission_terminal
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .is_empty()
            || self
                .closed
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .is_some())
            && let Some(wake) = wake
        {
            wake();
        }
    }

    pub fn decide_permission(
        &self,
        request: String,
        decision: morino_domain::session::permission::PermissionDecision,
    ) -> Result<u64, ConnectionError> {
        if request.len() > 1024
            || matches!(&decision, morino_domain::session::permission::PermissionDecision::Select(option) if option.len() > 1024)
        {
            return Err(ConnectionError::Backpressure);
        }
        if self
            .decision_slots
            .try_update(Ordering::AcqRel, Ordering::Acquire, |count| {
                (count < CAPACITY).then_some(count + 1)
            })
            .is_err()
        {
            return Err(ConnectionError::Backpressure);
        }
        let id = self.sequence.fetch_add(1, Ordering::Relaxed);
        self.commands
            .try_send(Command::DecidePermission {
                id,
                request,
                decision,
            })
            .map_err(|error| {
                self.decision_slots.fetch_sub(1, Ordering::AcqRel);
                if error.is_closed() {
                    ConnectionError::Closed
                } else {
                    ConnectionError::Backpressure
                }
            })?;
        Ok(id)
    }

    pub fn cancel(&self) -> Result<(), ConnectionError> {
        if self.commands.is_closed() {
            return Err(ConnectionError::Closed);
        }
        let id = self.pending.load(Ordering::Acquire);
        if id == 0 {
            return Ok(());
        }
        // Reserved notification plus an exact-target mailbox. Coalescing a
        // wake must not lose a newer target or cancel a later unrelated turn.
        self.cancel_requested.fetch_max(id, Ordering::AcqRel);
        match self.cancel.try_send(()) {
            Ok(()) | Err(async_channel::TrySendError::Full(())) => Ok(()),
            Err(async_channel::TrySendError::Closed(())) => Err(ConnectionError::Closed),
        }
    }

    /// Drain accepted updates before terminal connection evidence. Never blocks.
    pub fn poll(&self) -> Vec<Event> {
        self.poll_with_bytes()
            .into_iter()
            .map(|(event, _)| event)
            .collect()
    }

    pub(crate) fn poll_with_bytes(&self) -> Vec<(Event, usize)> {
        let terminal = self.closed.lock().unwrap_or_else(|e| e.into_inner()).take();
        let lock = self.event_lock.lock().unwrap_or_else(|e| e.into_inner());
        let mut queued = Vec::new();
        while let Ok(event) = self.events.try_recv() {
            queued.push(event);
        }
        let freed_bytes: usize = queued.iter().map(|event| event.bytes).sum();
        let drained_ordinary = !queued.is_empty();
        queued.extend(std::mem::take(
            &mut *self
                .permission_terminal
                .lock()
                .unwrap_or_else(|e| e.into_inner()),
        ));
        queued.sort_unstable_by_key(|event| event.order);
        if freed_bytes > 0 {
            self.bytes.fetch_sub(freed_bytes, Ordering::AcqRel);
        }
        drop(lock);
        if drained_ordinary {
            self.space_notify.notify_waiters();
        }
        let mut result = Vec::with_capacity(queued.len() + 3);
        for queued in queued {
            match &queued.event {
                Event::PromptFinished { .. } => {
                    self.prompt_custody.fetch_sub(1, Ordering::AcqRel);
                }
                Event::ConfigurationFinished { .. } | Event::ModeFinished { .. } => {
                    self.configuration_custody.store(false, Ordering::Release)
                }
                Event::PermissionSettled { .. } => {
                    self.permission_slots.fetch_sub(1, Ordering::AcqRel);
                }
                Event::PermissionDecisionFinished { .. } => {
                    self.decision_slots.fetch_sub(1, Ordering::AcqRel);
                }
                Event::SubagentsChanged => {
                    self.subagents_notified.store(false, Ordering::Release);
                }
                _ => {}
            }
            let bytes = queued.bytes;
            match queued.event {
                Event::Update(update) if update.session_id != self.session_id => result.push((
                    Event::ForeignSession {
                        session: update.session_id,
                    },
                    bytes,
                )),
                Event::Update(next) => {
                    if let Some((Event::Update(prev), prev_bytes)) = result.last_mut()
                        && try_coalesce_update(prev, prev_bytes, &next, bytes)
                    {
                        continue;
                    }
                    result.push((Event::Update(next), bytes));
                }
                event => result.push((event, bytes)),
            }
        }
        if let Some(terminal) = terminal {
            // Taking the terminal barrier before both queues guarantees all
            // accepted evidence is included and ordered before Closed.
            for id in terminal.pending {
                self.prompt_custody.fetch_sub(1, Ordering::AcqRel);
                result.push((
                    Event::PromptFinished {
                        id,
                        result: Err(terminal.result.as_ref().err().cloned().unwrap_or_else(|| {
                            "ACP connection closed before prompt finished".into()
                        })),
                    },
                    0,
                ));
            }
            if terminal.configuration != 0 {
                self.configuration_custody.store(false, Ordering::Release);
                result.push((
                    Event::ConfigurationFinished {
                        id: terminal.configuration,
                        result: Err(ConfigurationError::Unknown {
                            message: terminal.result.as_ref().err().cloned().unwrap_or_else(|| {
                                "ACP connection closed before configuration finished".into()
                            }),
                        }),
                    },
                    0,
                ));
            }
            result.push((Event::Closed(terminal.result), 0));
        }
        result
    }

    /// Close transport, terminate the owned process group, and await the worker.
    /// Physical completion is independently available through physical_exit().
    pub fn shutdown(&mut self, timeout: Duration) -> Result<(), ConnectionError> {
        let _ = self.stop.try_send(());
        self.commands.close();
        self.space_notify.notify_waiters();
        if self.worker.is_none() {
            return Ok(());
        }
        match self.finished.recv_timeout(timeout) {
            Ok(()) | Err(mpsc::RecvTimeoutError::Disconnected) => {
                if let Some(worker) = self.worker.take() {
                    worker.join();
                }
                Ok(())
            }
            Err(_) => Err(ConnectionError::ShutdownTimeout),
        }
    }
}

struct DriverCleanup {
    terminal: Arc<Mutex<Option<Terminal>>>,
    exiting: Shared,
    finished_tx: Option<mpsc::SyncSender<()>>,
    done: Arc<(Mutex<bool>, Condvar)>,
    result: Option<Result<(), String>>,
}

impl Drop for DriverCleanup {
    fn drop(&mut self) {
        {
            let mut physical_exit = self
                .exiting
                .physical_exit
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            if physical_exit.is_none() {
                *physical_exit = Some(None);
            }
        }
        let result = self
            .result
            .take()
            .unwrap_or_else(|| Err("ACP connection worker panicked".into()));
        let pending = std::mem::take(
            &mut *self
                .exiting
                .in_flight_prompts
                .lock()
                .unwrap_or_else(|e| e.into_inner()),
        );
        self.exiting.pending.store(0, Ordering::Release);
        let configuration = self.exiting.configuration.swap(0, Ordering::AcqRel);
        *self.terminal.lock().unwrap_or_else(|e| e.into_inner()) = Some(Terminal {
            result,
            pending,
            configuration,
        });
        // A wake must make both terminal evidence and the zero-time
        // join observable; otherwise custody can wait without a wake.
        if let Some(tx) = self.finished_tx.take() {
            let _ = tx.send(());
        }
        self.exiting.signal();
        *self.done.0.lock().unwrap_or_else(|e| e.into_inner()) = true;
        self.done.1.notify_all();
    }
}

impl Drop for AcpConnection {
    fn drop(&mut self) {
        let _ = self.shutdown(Duration::from_secs(2));
    }
}

fn try_coalesce_text_chunk(prev: &mut ContentChunk, next: &ContentChunk) -> bool {
    if prev.message_id.is_none() || prev.message_id != next.message_id || prev.meta != next.meta {
        return false;
    }
    match (&mut prev.content, &next.content) {
        (ContentBlock::Text(prev_text), ContentBlock::Text(next_text))
            if prev_text.annotations == next_text.annotations
                && prev_text.meta == next_text.meta =>
        {
            prev_text.text.push_str(&next_text.text);
            true
        }
        _ => false,
    }
}

/// Coalesces strictly adjacent text chunks belonging to the same explicit
/// `message_id` within `COALESCE_UPDATE_BYTES` without crossing turns or tool boundaries.
fn try_coalesce_update(
    prev: &mut SessionNotification,
    prev_bytes: &mut usize,
    next: &SessionNotification,
    next_bytes: usize,
) -> bool {
    if prev.session_id != next.session_id
        || prev.meta != next.meta
        || prev_bytes.saturating_add(next_bytes) > COALESCE_UPDATE_BYTES
    {
        return false;
    }
    let merged = match (&mut prev.update, &next.update) {
        (SessionUpdate::AgentMessageChunk(p), SessionUpdate::AgentMessageChunk(n)) => {
            try_coalesce_text_chunk(p, n)
        }
        (SessionUpdate::AgentThoughtChunk(p), SessionUpdate::AgentThoughtChunk(n)) => {
            try_coalesce_text_chunk(p, n)
        }
        _ => false,
    };
    if merged {
        *prev_bytes += next_bytes;
    }
    merged
}

#[cfg(test)]
mod tests {
    use std::time::Instant;

    use agent_client_protocol::v1::schema::{
        ContentBlock, ContentChunk, SessionId, SessionNotification, SessionUpdate, StopReason,
        TextContent,
    };
    use morino_domain::session::permission::PermissionConsumer;
    use tokio::sync::Notify;

    use super::*;

    #[test]
    fn immediate_cancel_follows_each_exact_prompt_without_a_peer_started_barrier() {
        let config = AcpAgentConfig::new("python3").args([
            format!("{}/tests/support/agent.py", env!("CARGO_MANIFEST_DIR")),
            "cancel".into(),
        ]);
        let mut connection = AcpConnection::connect(
            config,
            SessionOptions::new(std::env::current_dir().unwrap()),
        )
        .unwrap();
        connection.poll();
        for turn in 0..16 {
            let id = connection
                .prompt(vec![ContentBlock::Text(TextContent::new(format!(
                    "turn {turn}"
                )))])
                .unwrap();
            connection.cancel().unwrap();
            connection.cancel().unwrap();
            let deadline = Instant::now() + Duration::from_secs(5);
            let mut events = Vec::new();
            loop {
                events.extend(connection.poll());
                if events.iter().any(|event| matches!(event, Event::PromptFinished { id: current, .. } if *current == id)) { break; }
                assert!(
                    Instant::now() < deadline,
                    "immediate cancellation did not settle turn {turn}: {events:?}"
                );
                std::thread::yield_now();
            }
            assert_eq!(events.iter().filter(|event| matches!(event, Event::PromptFinished { id: current, result: Ok(response) } if *current == id && response.stop_reason == StopReason::Cancelled)).count(), 1);
            assert!(!events.iter().any(|event| matches!(event, Event::Closed(_))));
            connection.cancel().unwrap(); // An idle Stop must not cancel the next turn.
        }
        connection.shutdown(Duration::from_secs(3)).unwrap();
    }

    #[test]
    fn cancellation_retains_permission_settlement_while_the_ordinary_event_channel_is_full() {
        let consumer = PermissionConsumer::default();
        let _guard = consumer.acquire();
        let config = AcpAgentConfig::new("python3").args([
            format!("{}/tests/support/agent.py", env!("CARGO_MANIFEST_DIR")),
            "permission-pressure".into(),
        ]);
        let mut connection = AcpConnection::connect(
            config,
            SessionOptions::new(std::env::current_dir().unwrap())
                .with_permission_consumer(consumer),
        )
        .unwrap();
        connection.poll(); // Discard the startup baseline, not permission evidence.
        let id = connection
            .prompt(vec![ContentBlock::Text(
                agent_client_protocol::v1::schema::TextContent::new("pressure"),
            )])
            .unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        while connection.events.len() != EVENT_CAPACITY {
            assert!(Instant::now() < deadline, "ordinary channel never filled");
            assert!(!connection.is_closed());
            std::thread::sleep(Duration::from_millis(2));
        }
        connection.cancel().unwrap();
        // The cancel task queues terminal permission evidence independently. Do not
        // drain the ordinary channel until this is known to be present.
        while connection.permission_terminal.lock().unwrap().is_empty() {
            assert!(
                Instant::now() < deadline,
                "cancellation blocked by output pressure"
            );
            std::thread::sleep(Duration::from_millis(2));
        }
        let mut events = connection.poll();
        loop {
            if events.iter().any(
                |event| matches!(event, Event::PromptFinished { id: current, .. } if *current == id),
            ) {
                break;
            }
            assert!(Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(2));
            events.extend(connection.poll());
        }
        assert_eq!(
            events
                .iter()
                .filter(|event| matches!(event, Event::PermissionRequested(_)))
                .count(),
            1
        );
        assert_eq!(
            events
                .iter()
                .filter(|event| matches!(event, Event::PermissionSettled { .. }))
                .count(),
            1
        );
        let requested = events
            .iter()
            .position(|event| matches!(event, Event::PermissionRequested(_)))
            .unwrap();
        let settled = events
            .iter()
            .position(|event| matches!(event, Event::PermissionSettled { .. }))
            .unwrap();
        assert!(requested < settled);
        assert!(events.iter().any(|event| matches!(event, Event::PromptFinished { id: current, result: Ok(response) } if *current == id && response.stop_reason == agent_client_protocol::v1::schema::StopReason::Cancelled)));
        assert_eq!(connection.permission_slots.load(Ordering::Acquire), 0);
        connection.shutdown(Duration::from_secs(3)).unwrap();
    }

    #[test]
    fn explicit_message_id_text_chunks_coalesce_within_budget_without_crossing_turns_or_anonymous_chunks()
     {
        let sid = SessionId::new("s-1");
        let make_chunk = |msg_id: Option<&str>, text: &str, thought: bool| {
            let mut chunk = ContentChunk::new(ContentBlock::Text(TextContent::new(text)));
            chunk.message_id = msg_id.map(|id| id.to_owned().into());
            SessionNotification::new(
                sid.clone(),
                if thought {
                    SessionUpdate::AgentThoughtChunk(chunk)
                } else {
                    SessionUpdate::AgentMessageChunk(chunk)
                },
            )
        };

        let mut prev = make_chunk(Some("m-1"), "hello ", false);
        let mut prev_bytes = 6usize;
        let next = make_chunk(Some("m-1"), "world", false);
        assert!(try_coalesce_update(&mut prev, &mut prev_bytes, &next, 5));
        assert_eq!(prev_bytes, 11);
        match &prev.update {
            SessionUpdate::AgentMessageChunk(c) => match &c.content {
                ContentBlock::Text(t) => assert_eq!(t.text, "hello world"),
                other => panic!("unexpected content: {other:?}"),
            },
            other => panic!("unexpected update: {other:?}"),
        }

        // Anonymous chunks (message_id: None) never coalesce so backpressure tests remain exact.
        let mut anon = make_chunk(None, "a", false);
        let mut anon_bytes = 1usize;
        let anon_next = make_chunk(None, "b", false);
        assert!(!try_coalesce_update(
            &mut anon,
            &mut anon_bytes,
            &anon_next,
            1
        ));

        // Different message_id or message/thought kind or over COALESCE_UPDATE_BYTES never coalesce.
        assert!(!try_coalesce_update(
            &mut prev,
            &mut prev_bytes,
            &make_chunk(Some("m-2"), "other", false),
            5
        ));
        assert!(!try_coalesce_update(
            &mut prev,
            &mut prev_bytes,
            &make_chunk(Some("m-1"), "thought", true),
            7
        ));
        assert!(!try_coalesce_update(
            &mut prev,
            &mut prev_bytes,
            &make_chunk(Some("m-1"), "too big", false),
            COALESCE_UPDATE_BYTES
        ));
    }

    #[test]
    fn driver_cleanup_drop_populates_physical_exit_and_signals_wake_on_panic() {
        let (events_tx, _events_rx) = async_channel::bounded(4);
        let (fatal_tx, _fatal_rx) = async_channel::bounded(1);
        let (finished_tx, finished_rx) = mpsc::sync_channel(1);
        let physical_exit = Arc::new(Mutex::new(None));
        let backpressure_exceeded = Arc::new(AtomicBool::new(false));
        let wake_count = Arc::new(AtomicUsize::new(0));
        let wake_counter = wake_count.clone();
        let shared = Shared {
            events: events_tx,
            bytes: Arc::new(AtomicUsize::new(0)),
            pending: Arc::new(AtomicU64::new(3)),
            in_flight_prompts: Arc::new(Mutex::new(vec![3])),
            configuration: Arc::new(AtomicU64::new(5)),
            wake: Arc::new(Mutex::new(Some(Arc::new(move || {
                wake_counter.fetch_add(1, Ordering::AcqRel);
            })))),
            fatal: fatal_tx,
            failed: Arc::new(AtomicBool::new(false)),
            backpressure_exceeded: backpressure_exceeded.clone(),
            auto_approve: Arc::new(AtomicBool::new(false)),
            physical_exit: physical_exit.clone(),
            permission_terminal: Arc::new(Mutex::new(Vec::new())),
            permission_slots: Arc::new(AtomicUsize::new(0)),
            order: Arc::new(AtomicU64::new(1)),
            event_lock: Arc::new(Mutex::new(())),
            cancel_requested: Arc::new(AtomicU64::new(0)),
            space_notify: Arc::new(Notify::new()),
            subagents: Arc::new(Mutex::new(
                crate::v2::subagents::V2SubagentTracker::default(),
            )),
            subagents_notified: Arc::new(AtomicBool::new(false)),
        };
        let _ = shared.fail("ACP event bytes exceed capacity");
        assert!(backpressure_exceeded.load(Ordering::Acquire));

        let terminal = Arc::new(Mutex::new(None));
        let done = Arc::new((Mutex::new(false), Condvar::new()));
        let cleanup = DriverCleanup {
            terminal: terminal.clone(),
            exiting: shared,
            finished_tx: Some(finished_tx),
            done: done.clone(),
            result: None,
        };
        drop(cleanup);

        assert_eq!(*physical_exit.lock().unwrap(), Some(None));
        let recorded = terminal.lock().unwrap().take().expect("terminal recorded");
        assert!(recorded.result.unwrap_err().contains("panicked"));
        assert_eq!(recorded.pending, vec![3]);
        assert_eq!(recorded.configuration, 5);
        assert!(finished_rx.try_recv().is_ok());
        assert!(wake_count.load(Ordering::Acquire) >= 1);
        assert!(*done.0.lock().unwrap());
    }
}
