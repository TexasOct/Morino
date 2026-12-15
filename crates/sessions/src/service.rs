//! Backend-owned session execution authority.
//!
//! The desktop view used to own the process driver: it scheduled start workers,
//! poll workers and bounded stops from a GPUI controller and held the process
//! reservation tokens beside the entity. This module moves that authority to a
//! headless service so a disappearing panel cannot orphan process work.
//!
//! The service is transport-independent and GPUI-free. It keeps one
//! [`SessionRuntimeHost`] per open session for accepted-command receipts and
//! start reservations, and it owns the scheduling seam that used to live in the
//! UI controller:
//!
//! - start reservation, completion matching and bounded retry (see `startup`);
//! - poll scheduling with an empty-poll wake and burst delivery (see `poll`);
//! - exact-generation stop scheduling and acknowledgement (see `stop`);
//! - the idle-release grace predicate (see `idle`).
//!
//! This file holds the struct, shared state, public vocabulary, constructors and
//! facade accessors. Scheduling behaviour is split by change domain into the
//! `lifecycle`, `startup`, `stop`, `idle`, `poll`, `prompt`, `queue`,
//! `validation`, `command`, `inspection` and `logging` children.
//!
//! Runtime access is behind [`RuntimeAdapter`] (the neutral `AgentRuntimeHost`).
//! Desktop supplies a registered implementation; tests inject deterministic hosts.

use std::{
    collections::{HashMap, VecDeque},
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex, TryLockError,
        atomic::AtomicU64,
        mpsc::{self, Receiver, Sender},
    },
    time::{Duration, Instant},
};

use octarium_agent_protocol::{RecordedSelection, SessionIntent};
use octarium_api::{
    BackendError, ErrorCode,
    identity::{RuntimeLease, ServiceId, SessionKey, WorkspaceKey},
};

use super::runtime::host::{PendingCommand, SessionRuntimeHost};
use crate::{
    agents::SessionAgentDirectory,
    domain::SessionId,
    runtime::{
        EventReadyWake, RuntimeCommandError, RuntimeEvent, RuntimeStatus, RuntimeStopOutcome,
    },
};

mod adapter;
mod bounded;
mod command;
mod dispatch;
mod idle;
mod inspection;
mod lifecycle;
mod logging;
mod poll;
mod prompt;
mod provisioning;
mod queue;
mod startup;
mod stop;
#[cfg(test)]
mod tests;
mod validation;

pub(crate) use adapter::RuntimeAdapter;
pub use adapter::{WorkerJob, WorkerSpawner};
pub use bounded::BoundedPollFailure;
pub use dispatch::{
    DispatchRevocation, DispatchRevoked, RuntimeDispatchOwner, RuntimeDispatchPermit,
};
pub use provisioning::{ReservedPromptDispatch, ReservedPromptReceipt};

use self::{bounded::BoundedPollState, poll::PollOutcome};

/// Registered product facts captured without consulting session membership.
pub type PreselectedAgentProduct = (
    Arc<dyn octarium_agent_protocol::AgentProfile>,
    Arc<dyn octarium_agent_protocol::AgentCatalog>,
);

/// Captured-byte decoder policy. Construction never invokes this callback.
pub type HistoryPreviewReader = Arc<
    dyn Fn(&Path, &SessionId, &[u8]) -> Result<octarium_agent_protocol::SavedHistory, String>
        + Send
        + Sync,
>;

#[derive(Clone)]
pub struct HistoryPreviewPolicy {
    pub max_bytes: u64,
    pub reader: Option<HistoryPreviewReader>,
}

impl Default for HistoryPreviewPolicy {
    fn default() -> Self {
        Self {
            max_bytes: octarium_domain::files::DEFAULT_HISTORY_PREVIEW_BYTES,
            reader: None,
        }
    }
}

impl HistoryPreviewPolicy {
    pub fn with_max_bytes(mut self, max_bytes: u64) -> Self {
        self.max_bytes = max_bytes;
        self
    }

    /// The decoder receives only captured source data and expected identity.
    pub fn new(max_bytes: u64, reader: HistoryPreviewReader) -> Self {
        Self {
            max_bytes,
            reader: Some(reader),
        }
    }
}

/// Absolute budget for an exact-generation stop and its acknowledgement.
pub const STOP_TIMEOUT: Duration = Duration::from_secs(10);
/// Absolute cold-start budget, including worker scheduling, filesystem/SDK
/// discovery and the adapter handshake. Keep this outside adapters' own budgets;
/// timeout still retires the original worker and stops any late generation.
pub const START_TIMEOUT: Duration = Duration::from_secs(60);
/// Maximum events moved from a retained poll batch per drain.
pub const EVENT_QUOTA: usize = 64;
/// Reserve lifecycle progress independently of a busy event stream.
pub const LIFECYCLE_QUOTA: usize = 2;
/// Retry only unsent work. The shell's idle tick is 80 ms.
pub const MAX_START_RETRIES: u8 = 120;
/// Maximum automatic recovery attempts for an interrupted session with active/pending work.
pub const MAX_RECOVERY_ATTEMPTS: u32 = 3;
/// Initial automatic recovery delays (`[1s, 3s, 10s]`, bounded jitter applied above 500ms).
pub const DEFAULT_RECOVERY_BACKOFF: [Duration; 3] = [
    Duration::from_secs(1),
    Duration::from_secs(3),
    Duration::from_secs(10),
];

/// Why a session execution request was refused.
///
/// Mirrors the shipped controller feedback so the client keeps its typed
/// refusals after the authority moves. It is intentionally not the API
/// `BackendError`: the API maps these at the `LocalBackend` boundary.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ExecutionFeedback {
    /// No session with this identity is retained by this service.
    NotOpen,
    /// A start request is already in flight for this identity.
    Starting,
    /// The runtime is stopping; new commands must not reach the old process.
    Stopping,
    /// Another thread holds the runtime mutex. Callers must not block a frame.
    Busy,
    /// The runtime command queue is full; nothing was delivered.
    Backpressure,
    /// The runtime's process worker is gone.
    Disconnected,
    /// The captured implementation does not support this operation.
    Unsupported {
        capability: octarium_agent_protocol::Capability,
    },
    /// The runtime refused the command before execution.
    Rejected(String),
    /// The process could not be started.
    StartFailed(String),
}

impl From<RuntimeCommandError> for ExecutionFeedback {
    fn from(error: RuntimeCommandError) -> Self {
        match error {
            RuntimeCommandError::NotRunning { .. } => Self::Starting,
            RuntimeCommandError::Stopping { .. } => Self::Stopping,
            RuntimeCommandError::Backpressure { .. } => Self::Backpressure,
            RuntimeCommandError::Disconnected { .. } => Self::Disconnected,
            RuntimeCommandError::Unsupported { capability } => Self::Unsupported { capability },
            RuntimeCommandError::InvalidCommand => {
                Self::Rejected(String::from("invalid runtime command"))
            }
            RuntimeCommandError::Rejected { message, .. } => Self::Rejected(message),
        }
    }
}

/// Whether a command may be delivered now or the start is still pending.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ExecutionReady {
    /// A generation is attached; commands may be delivered.
    Attached,
    /// A start request is scheduled or already in flight.
    Starting,
}

#[derive(Clone, Debug)]
pub enum PromptFailure {
    Feedback(ExecutionFeedback),
    Input(octarium_domain::session::prompt::PromptInputError),
    StaleGeneration,
    DeadlineExceeded,
}

/// One completed off-thread runtime start request.
#[derive(Debug)]
pub struct StartOutcome {
    pub session_id: SessionId,
    pub token: u64,
    /// The supervisor generation, or the reason the start failed.
    pub result: Result<octarium_agent_protocol::AgentStartResult, String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StartAttemptFailure {
    Failed(String),
    Refused(ExecutionFeedback),
    Retired,
}

/// Startup intent identity is distinct from a worker reservation token.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StartAttemptObservation {
    started: Instant,
    logged: bool,
    phase: &'static str,
    reason: &'static str,
    pub identity: u64,
    pub worker_token: Option<u64>,
    pub terminal: Option<Result<u64, StartAttemptFailure>>,
}

struct StartDelivery {
    outcome: StartOutcome,
    phase: &'static str,
    reason: &'static str,
    exit_reason: Option<octarium_agent_protocol::ExitReason>,
}
/// A closed session's start may still create a process on its worker. Keep the
/// identity reserved across close/reopen until that exact generation is reaped.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RetiringStart {
    Pending(u64),
    Stopping(u64),
}

/// Result of one bounded service drain.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DrainResult {
    /// Events moved into the projection queue in this call.
    pub processed: usize,
    /// Events still queued for projection or retained in a poll batch.
    pub deferred: usize,
    /// This call claimed one nonempty runtime poll-result batch. Empty and
    /// refused intake does not count, and later quota moves from a retained
    /// batch are not a new receipt.
    pub received_events: bool,
    /// A runtime poll is in flight; its batch arrives on a later drain.
    pub poll_scheduled: bool,
    /// Deferred intake, projection or lifecycle work still needs another call.
    pub needs_frame: bool,
}

/// One idle-release observation: the service has scheduled a stop for this
/// generation and now reports it so the client can retag the tab.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IdleRelease {
    pub session_id: SessionId,
    pub generation: u64,
}

/// Outcome of routing one drained event through the service.
#[derive(Clone, Debug, PartialEq)]
pub enum RoutedExecutionEvent {
    /// Event belongs to the attached generation and should be projected.
    ///
    /// Boxed because a normalized [`RuntimeEvent`] is far larger than the other
    /// variants; this keeps the routing result cheap to return from every call.
    Delivered(Box<RuntimeEvent>),
    /// The runtime exited; ownership for this generation is released.
    Released {
        observation: octarium_agent_protocol::AgentObservation,
        code: Option<i32>,
        session_id: SessionId,
        generation: u64,
    },
    /// Stale generation, unknown session, or a foreign event.
    Rejected,
}

/// Launch-only policy retained by the exact owner until its native result attaches.
struct FreshStart {
    epoch: u64,
    selection: RecordedSelection,
    profile: Arc<dyn octarium_agent_protocol::AgentProfile>,
    catalog: Arc<dyn octarium_agent_protocol::AgentCatalog>,
}

/// Retained execution state for one open session identity.
struct OwnedSession {
    host: SessionRuntimeHost<ExecutionFeedback>,
    start_attempt: Option<StartAttemptObservation>,
    prompt_ready: Option<u64>,
    /// Derived admission fact, never a second settings/configuration owner.
    prompt_input: Option<(u64, octarium_domain::session::prompt::PromptInputPolicy)>,
    prompt_settings_ready: Option<u64>,
    dispatch_settings: Option<(u64, octarium_api::workspace::drafts::WorkspaceDraftSettings)>,
    /// Shared generation-local denial works even while a poll owns the runtime.
    queue_dispatch_gate: Option<(u64, octarium_agent_protocol::QueueDispatchGate)>,
    startup_selection: Option<RecordedSelection>,
    fresh_start: Option<FreshStart>,
    delivered_prompt_lease: Option<RuntimeLease>,
    prompt_failure: Option<(u64, PromptFailure)>,
    /// Workspace identity this session is scoped to.
    workspace: WorkspaceKey,
    /// Runtime generation this service currently owns.
    generation: Option<u64>,
    /// Workspace root captured at open time for the start argv.
    workspace_root: PathBuf,
    /// Captured implementation handle, forwarded unchanged at launch.
    native: Option<octarium_agent_protocol::NativeSessionRef>,
    native_identity: Option<octarium_agent_protocol::NativeSessionIdentity>,
    /// Whether the conversation reducer currently reports active work.
    has_active_work: bool,
    /// False once a close decision or release removed the tab.
    close_open: bool,
    last_exit_reason: Option<octarium_agent_protocol::ExitReason>,
    pending_exit_reason: Option<octarium_agent_protocol::ExitReason>,
    negotiated_recovery: Option<octarium_agent_protocol::SessionRecoverySupport>,
    recovery_attempts: u32,
    recovery_exhausted: bool,
    recovery_next_at: Option<Instant>,
    had_work_at_exit: bool,
    attached_at: Option<Instant>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReleaseCapture {
    open: bool,
    generation: Option<u64>,
    start: Option<u64>,
    retiring: Option<RetiringStart>,
    status: RuntimeStatus,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReleaseOwnership {
    open: bool,
    generation: Option<u64>,
    start: Option<u64>,
    retiring: Option<RetiringStart>,
}

impl ReleaseOwnership {
    pub fn reconciles_drained_generation(&self, actual: &Self, expected_gen: u64) -> bool {
        self.generation == Some(expected_gen)
            && actual.generation.is_none()
            && actual.start.is_none()
            && actual.retiring.is_none()
            && actual.open == self.open
    }
}

pub enum CommandAttemptError {
    MutexWouldBlock,
    Refused(ExecutionFeedback),
}
impl From<ExecutionFeedback> for CommandAttemptError {
    fn from(error: ExecutionFeedback) -> Self {
        Self::Refused(error)
    }
}

pub enum InspectionAttemptError {
    MutexWouldBlock,
    Refused(BackendError),
}

impl From<BackendError> for InspectionAttemptError {
    fn from(error: BackendError) -> Self {
        Self::Refused(error)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RuntimeOwnership {
    Detached,
    Starting,
    Attached(u64),
    Draining(u64),
    Replaced { expected: u64, actual: u64 },
    Uncertain(u64),
}

/// Unified internal connection lifecycle for a retained open session.
/// Kept orthogonal to `Domain::RuntimeState` and `ConversationPhase`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ConnectionLifecycle {
    Dormant,
    Connecting,
    Ready(u64),
    Draining(u64),
    Disconnected(octarium_agent_protocol::ExitReason),
    Recovering { attempt: u32 },
    Failed(octarium_agent_protocol::ExitReason),
}

#[derive(Clone, Debug)]
pub enum CaptureAttemptError {
    MutexWouldBlock,
    Draining {
        generation: u64,
        status: RuntimeStatus,
    },
    Refused(BackendError),
}

impl From<BackendError> for CaptureAttemptError {
    fn from(error: BackendError) -> Self {
        Self::Refused(error)
    }
}

struct StopOperation {
    outcome: &'static str,
    started: Instant,
    logged: bool,
    deadline: Instant,
    result: Option<Result<(), BackendError>>,
    absent: Option<BackendError>,
    unsubmitted: bool,
    #[cfg(any(test, feature = "test-support"))]
    execution: Arc<AtomicU64>,
}

/// Facts about the original exact-stop owner. 0=queued, 1=entered, 2=returned.
#[cfg(any(test, feature = "test-support"))]
#[derive(Clone, Debug)]
pub struct TestStopObservation {
    pub lease: RuntimeLease,
    pub deadline: Instant,
    pub submitted: bool,
    pub execution_stage: u64,
    pub result: Option<Result<(), BackendError>>,
    pub owns_generation: bool,
}

struct StopDelivery {
    id: SessionId,
    generation: u64,
    result: Result<RuntimeStopOutcome, BackendError>,
}

#[derive(Default)]
struct ProducerState {
    next: u64,
    running: std::collections::HashSet<u64>,
    unclaimed: std::collections::HashSet<u64>,
    broken: bool,
}
struct ProducerResult<T> {
    id: u64,
    value: T,
}
struct ProducerGuard {
    id: u64,
    state: Arc<Mutex<ProducerState>>,
    submitted: bool,
}
impl Drop for ProducerGuard {
    fn drop(&mut self) {
        if let Ok(mut state) = self.state.lock()
            && (!state.running.remove(&self.id) || !self.submitted || std::thread::panicking())
        {
            state.broken = true;
        }
    }
}
fn producer_lock_error<T>(error: TryLockError<T>) -> BackendError {
    match error {
        TryLockError::WouldBlock => {
            BackendError::new(ErrorCode::Busy, "producer accounting is busy")
        }
        TryLockError::Poisoned(_) => {
            BackendError::new(ErrorCode::WorkerFailed, "producer accounting is poisoned")
        }
    }
}

/// Headless owner of start, poll and stop scheduling for open sessions.
///
/// `A` is the captured agent host; the service does not select an implementation.
struct DetachedQueueReceipts {
    operation: octarium_api::RequestId,
    lease: RuntimeLease,
    pending: HashMap<String, PendingCommand>,
    /// Canonical typed evidence only: status, queued disposition and ordered
    /// clear captions. No retained clone of arbitrary raw envelope/object trees.
    captured: HashMap<String, Box<[u8]>>,
}

pub struct RuntimeService<A> {
    logger: Option<octarium_logging::Logger>,
    last_diagnostic_generation: u64,
    service: ServiceId,
    permission_consumer: octarium_domain::session::permission::PermissionConsumer,
    prompt_delivery_paused: bool,
    sessions: HashMap<SessionId, OwnedSession>,
    /// Call-local producers and withdrawal owners survive session close/reopen.
    dispatch_jobs: HashMap<u64, provisioning::DispatchJob>,
    dispatch_tx: Sender<ProducerResult<provisioning::DispatchDelivery>>,
    dispatch_rx: Receiver<ProducerResult<provisioning::DispatchDelivery>>,
    /// Exact receipts detached from expired observers. This is the sole receipt-ID
    /// table for these receipts and survives ordinary host/epoch cleanup.
    queue_physical: Vec<DetachedQueueReceipts>,
    queue_owners: Vec<(octarium_api::RequestId, RuntimeLease, Instant)>,
    queue_custody_releases: Vec<RuntimeLease>,
    queue_pinned_owners: Vec<(octarium_api::RequestId, RuntimeLease)>,
    /// Original transaction authority, retained across detached late receipts.
    /// The owned token never borrows the supervisor or a replacement generation.
    queue_dispatch_holds: Vec<(
        octarium_api::RequestId,
        RuntimeLease,
        octarium_agent_protocol::QueueDispatchHold,
    )>,
    runtime: Arc<Mutex<A>>,
    session_root: PathBuf,
    events: VecDeque<RuntimeEvent>,
    /// One worker batch, retained without copying the whole batch in one frame.
    poll_batch: VecDeque<RuntimeEvent>,
    // Only the examined resident prefix; invalidated on a normal dequeue.
    history_scan_prefix: usize,
    history_scan_lanes: std::collections::HashSet<SessionId>,
    bounded_poll: Option<BoundedPollState>,
    poll_tx: Sender<ProducerResult<(u64, PollOutcome)>>,
    poll_rx: Receiver<ProducerResult<(u64, PollOutcome)>>,
    poll_in_flight: bool,
    /// A claimed poll must leave one maintenance turn after its guard finishes
    /// before drain schedules another producer over the completion barrier.
    poll_maintenance: Option<u64>,
    #[cfg(any(test, feature = "test-support"))]
    poll_after_submit: Option<Arc<dyn Fn() + Send + Sync>>,
    /// Producer enqueue notifications are counted independently of frame tokens.
    event_wake_epoch: Arc<AtomicU64>,
    drained_event_epoch: u64,
    event_wake_exhausted: Arc<std::sync::atomic::AtomicBool>,
    stop_tx: Sender<ProducerResult<StopDelivery>>,
    stop_rx: Receiver<ProducerResult<StopDelivery>>,
    deferred_stops: VecDeque<StopDelivery>,
    unsubmitted_stops: VecDeque<(SessionId, u64)>,
    stops: HashMap<(SessionId, u64), StopOperation>,
    stop_order: VecDeque<(SessionId, u64)>,
    #[cfg(any(test, feature = "test-support"))]
    test_stop_dispatch: Option<(RuntimeLease, std::sync::mpsc::SyncSender<WorkerJob>)>,
    start_tx: Sender<ProducerResult<StartDelivery>>,
    start_rx: Receiver<ProducerResult<StartDelivery>>,
    deferred_starts: VecDeque<StartDelivery>,
    /// Monotonically increasing start-request token, matched by identity.
    next_start_token: u64,
    next_start_attempt: u64,
    retiring_starts: HashMap<SessionId, RetiringStart>,
    recovery_backoff: [Duration; 3],
    workers: WorkerSpawner,
    poll_executor: WorkerSpawner,
    opening_executor: WorkerSpawner,
    history_preview_policy: HistoryPreviewPolicy,
    agent_catalog: Arc<dyn octarium_agent_protocol::AgentCatalog>,
    agent_profile: Option<Arc<dyn octarium_agent_protocol::AgentProfile>>,
    agents: Option<Arc<dyn SessionAgentDirectory>>,
    discovery_executor: Option<WorkerSpawner>,
    worker_wake: Option<Arc<dyn Fn() + Send + Sync>>,
    event_ready_wake: Arc<Mutex<Option<EventReadyWake>>>,
    producers: Arc<Mutex<ProducerState>>,
    retiring: bool,
    setup_tx: Sender<ProducerResult<()>>,
    setup_rx: Receiver<ProducerResult<()>>,
}

pub enum InspectionTransport {
    Session(SessionIntent),
    DiscoverSubagents,
    Subagent(octarium_agent_protocol::SubagentAction),
}
impl From<SessionIntent> for InspectionTransport {
    fn from(intent: SessionIntent) -> Self {
        Self::Session(intent)
    }
}
impl From<octarium_agent_protocol::SubagentAction> for InspectionTransport {
    fn from(action: octarium_agent_protocol::SubagentAction) -> Self {
        Self::Subagent(action)
    }
}

impl<A: RuntimeAdapter + 'static> RuntimeService<A> {
    pub fn with_logger(mut self, logger: Option<octarium_logging::Logger>) -> Self {
        self.logger = logger;
        self
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn set_test_logger(&mut self, logger: octarium_logging::Logger) {
        self.logger = Some(logger);
    }

    pub fn logger(&self) -> Option<&octarium_logging::Logger> {
        self.logger.as_ref()
    }

    /// Deterministic construction for the headless harness.
    pub fn with_catalog_runtime(
        service: ServiceId,
        runtime: A,
        workers: WorkerSpawner,
        session_root: PathBuf,
        catalog: Arc<dyn octarium_agent_protocol::AgentCatalog>,
    ) -> Self {
        let (poll_tx, poll_rx) = mpsc::channel();
        let (stop_tx, stop_rx) = mpsc::channel();
        let (start_tx, start_rx) = mpsc::channel();
        let (setup_tx, setup_rx) = mpsc::channel();
        let (dispatch_tx, dispatch_rx) = mpsc::channel();
        let permission_consumer =
            octarium_domain::session::permission::PermissionConsumer::default();
        let mut runtime = runtime;
        runtime.set_permission_consumer(permission_consumer.clone());
        Self {
            service,
            permission_consumer,
            prompt_delivery_paused: false,
            sessions: HashMap::new(),
            dispatch_jobs: HashMap::new(),
            dispatch_tx,
            dispatch_rx,
            queue_physical: Vec::new(),
            queue_owners: Vec::new(),
            queue_custody_releases: Vec::new(),
            queue_pinned_owners: Vec::new(),
            queue_dispatch_holds: Vec::new(),
            logger: None,
            last_diagnostic_generation: 0,
            runtime: Arc::new(Mutex::new(runtime)),
            session_root,
            events: VecDeque::new(),
            poll_batch: VecDeque::new(),
            history_scan_prefix: 0,
            history_scan_lanes: Default::default(),
            bounded_poll: None,
            poll_tx,
            poll_rx,
            poll_in_flight: false,
            poll_maintenance: None,
            #[cfg(any(test, feature = "test-support"))]
            poll_after_submit: None,
            event_wake_epoch: Arc::new(AtomicU64::new(0)),
            drained_event_epoch: 0,
            event_wake_exhausted: Arc::new(std::sync::atomic::AtomicBool::new(false)),
            stop_tx,
            stop_rx,
            deferred_stops: VecDeque::new(),
            unsubmitted_stops: VecDeque::new(),
            stops: HashMap::new(),
            stop_order: VecDeque::new(),
            #[cfg(any(test, feature = "test-support"))]
            test_stop_dispatch: None,
            start_tx,
            start_rx,
            deferred_starts: VecDeque::new(),
            next_start_token: 0,
            next_start_attempt: 0,
            retiring_starts: HashMap::new(),
            recovery_backoff: DEFAULT_RECOVERY_BACKOFF,
            poll_executor: workers.clone(),
            opening_executor: workers.clone(),
            history_preview_policy: HistoryPreviewPolicy::default(),
            agent_catalog: catalog,
            agent_profile: None,
            agents: None,
            discovery_executor: None,
            workers,
            worker_wake: None,
            event_ready_wake: Arc::new(Mutex::new(None)),
            producers: Arc::new(Mutex::new(ProducerState::default())),
            retiring: false,
            setup_tx,
            setup_rx,
        }
    }

    pub fn permission_consumer(&self) -> octarium_domain::session::permission::PermissionConsumer {
        self.permission_consumer.clone()
    }

    pub fn with_agent_profile(
        mut self,
        profile: Option<Arc<dyn octarium_agent_protocol::AgentProfile>>,
    ) -> Self {
        self.agent_profile = profile;
        self
    }

    pub fn agent_profile(&self) -> Option<Arc<dyn octarium_agent_protocol::AgentProfile>> {
        self.agent_profile.clone()
    }

    pub fn with_agent_directory(mut self, agents: Option<Arc<dyn SessionAgentDirectory>>) -> Self {
        self.agents = agents;
        self
    }

    pub fn agent_directory(&self) -> Option<Arc<dyn SessionAgentDirectory>> {
        self.agents.clone()
    }

    pub fn session_profile(
        &self,
        id: &SessionId,
    ) -> Option<Arc<dyn octarium_agent_protocol::AgentProfile>> {
        if let Some(fresh) = self
            .sessions
            .get(id)
            .and_then(|owned| owned.fresh_start.as_ref())
        {
            return Some(fresh.profile.clone());
        }
        match &self.agents {
            Some(agents) => agents.profile(id),
            None => self.agent_profile.clone(),
        }
    }

    pub fn session_storage_root(
        &self,
        id: &SessionId,
        workspace: &Path,
    ) -> Result<PathBuf, octarium_agent_protocol::AgentCatalogError> {
        match &self.agents {
            Some(agents) => agents.session_root(id, workspace),
            None => Ok(self.session_root.clone()),
        }
    }

    pub fn session_catalog(
        &self,
        id: &SessionId,
    ) -> Result<
        Arc<dyn octarium_agent_protocol::AgentCatalog>,
        octarium_agent_protocol::AgentCatalogError,
    > {
        if let Some(fresh) = self
            .sessions
            .get(id)
            .and_then(|owned| owned.fresh_start.as_ref())
        {
            return Ok(fresh.catalog.clone());
        }
        match &self.agents {
            Some(agents) => agents.bound_catalog(id),
            None => Ok(self.agent_catalog.clone()),
        }
    }

    pub fn history_catalog(
        &self,
        id: &SessionId,
    ) -> Result<
        (
            Arc<dyn octarium_agent_protocol::AgentCatalog>,
            octarium_agent_protocol::NativeSessionIdentity,
        ),
        octarium_agent_protocol::AgentCatalogError,
    > {
        match &self.agents {
            Some(agents) => agents.history_catalog(id),
            None => {
                let catalog = self.agent_catalog.clone();
                let native = catalog.confirmed_identity(id).ok_or_else(|| {
                    octarium_agent_protocol::AgentCatalogError::Conflict {
                        detail: "History native identity is unavailable".into(),
                    }
                })?;
                Ok((catalog, native))
            }
        }
    }

    /// Static preselected product lookup; never resolves or mutates membership.
    pub fn fresh_registration(&self, agent: &str) -> Result<PreselectedAgentProduct, BackendError> {
        if let Some(agents) = &self.agents {
            let registration = agents.preselected_registration(agent)?;
            let catalog = registration.catalog.ok_or_else(|| {
                BackendError::new(
                    ErrorCode::Unsupported,
                    "fresh product has no offline catalog",
                )
            })?;
            Ok((registration.profile, catalog))
        } else {
            let profile = self
                .agent_profile
                .as_ref()
                .filter(|profile| profile.identity().key.as_str() == agent)
                .ok_or_else(|| {
                    BackendError::new(ErrorCode::Unsupported, "fresh product is not registered")
                })?;
            Ok((profile.clone(), self.agent_catalog.clone()))
        }
    }

    pub fn opening_catalog(
        &self,
        id: &SessionId,
        agent: Option<&str>,
    ) -> Result<
        (
            Option<String>,
            Arc<dyn octarium_agent_protocol::AgentCatalog>,
        ),
        BackendError,
    > {
        if let Some(agents) = &self.agents {
            let key = agents.candidate_key(id, agent)?;
            Ok((
                Some(key.as_str().to_owned()),
                agents.candidate_catalog(id, Some(key.as_str()))?,
            ))
        } else {
            if let Some(agent) = agent
                && self
                    .agent_profile
                    .as_ref()
                    .is_none_or(|profile| profile.identity().key.as_str() != agent)
            {
                return Err(BackendError::new(
                    ErrorCode::Unsupported,
                    "Agent is not registered",
                ));
            }
            Ok((agent.map(str::to_owned), self.agent_catalog.clone()))
        }
    }

    pub fn bind_selected_agent(
        &self,
        id: &SessionId,
        agent: Option<&str>,
    ) -> Result<(), BackendError> {
        if let Some(agents) = &self.agents {
            agents.bind_selected(id, agent)?;
        } else if let Some(agent) = agent
            && self
                .agent_profile
                .as_ref()
                .is_none_or(|profile| profile.identity().key.as_str() != agent)
        {
            return Err(BackendError::new(
                ErrorCode::Unsupported,
                "Agent is not registered",
            ));
        }
        Ok(())
    }

    /// Commits a fresh session owner and its project preference together.
    pub fn bind_new_with_project_agent(
        &self,
        id: &SessionId,
        agent: &str,
    ) -> Result<(), BackendError> {
        let agents = self.agents.as_ref().ok_or_else(|| {
            BackendError::new(
                ErrorCode::Unsupported,
                "atomic project agent creation unavailable",
            )
        })?;
        agents.bind_new_with_project_agent(id, agent)?;
        Ok(())
    }

    /// Service identity this runtime is scoped to.
    pub fn service_id(&self) -> &ServiceId {
        &self.service
    }

    pub fn with_agent_catalog(
        mut self,
        catalog: Arc<dyn octarium_agent_protocol::AgentCatalog>,
    ) -> Self {
        self.agent_catalog = catalog;
        self
    }

    pub fn agent_catalog(&self) -> Arc<dyn octarium_agent_protocol::AgentCatalog> {
        self.agent_catalog.clone()
    }

    pub fn session_root(&self) -> &Path {
        &self.session_root
    }

    /// Selects the executor for single-flight runtime polls without changing
    /// start, stop, or filesystem job execution.
    pub fn with_poll_executor(mut self, workers: WorkerSpawner) -> Self {
        self.poll_executor = workers;
        self
    }

    /// Selects filesystem/catalog job execution before handing this service to
    /// LocalBackend. Runtime start, poll and stop retain their original executor.
    pub fn with_opening_executor(mut self, workers: WorkerSpawner) -> Self {
        self.opening_executor = workers;
        self
    }

    pub fn opening_workers(&self) -> WorkerSpawner {
        self.opening_executor.clone()
    }

    pub fn with_history_preview_policy(mut self, policy: HistoryPreviewPolicy) -> Self {
        self.history_preview_policy = policy;
        self
    }

    pub fn history_preview_policy(&self) -> HistoryPreviewPolicy {
        self.history_preview_policy.clone()
    }

    /// Overrides discovery execution; by default discovery uses the opening executor.
    pub fn with_discovery_executor(mut self, workers: WorkerSpawner) -> Self {
        self.discovery_executor = Some(workers);
        self
    }

    pub fn discovery_workers(&self) -> WorkerSpawner {
        self.discovery_executor
            .clone()
            .unwrap_or_else(|| self.opening_workers())
    }

    /// Exact generation receipt for this session, scoped by backend/service and
    /// workspace. `None` when no generation is attached.
    pub fn lease(&self, id: &SessionId) -> Option<RuntimeLease> {
        let owned = self.sessions.get(id)?;
        let generation = owned.generation?;
        Some(RuntimeLease {
            service: self.service.clone(),
            session: SessionKey {
                workspace: owned.workspace.clone(),
                session: id.clone(),
            },
            generation,
        })
    }

    /// True while a session with this identity is retained.
    pub fn is_open(&self, id: &SessionId) -> bool {
        self.sessions.contains_key(id)
    }

    /// Generation currently attached to this identity, if any.
    pub fn generation(&self, id: &SessionId) -> Option<u64> {
        self.sessions.get(id).and_then(|owned| owned.generation)
    }

    /// True while a start worker is outstanding for this identity.
    pub fn is_starting(&self, id: &SessionId) -> bool {
        self.sessions
            .get(id)
            .is_some_and(|owned| owned.host.start_token.is_some())
    }

    fn release_in_flight(&self, id: &SessionId) -> bool {
        self.generation(id)
            .is_some_and(|generation| self.stops.contains_key(&(id.clone(), generation)))
    }

    fn lock_runtime_ui(&self) -> Result<std::sync::MutexGuard<'_, A>, ExecutionFeedback> {
        self.runtime.try_lock().map_err(|error| match error {
            TryLockError::WouldBlock => ExecutionFeedback::Busy,
            TryLockError::Poisoned(_) => ExecutionFeedback::Disconnected,
        })
    }

    #[cfg(any(test, feature = "runtime-test-support"))]
    pub fn test_runtime(&self) -> Arc<Mutex<A>> {
        Arc::clone(&self.runtime)
    }
}
