use std::{
    collections::HashMap,
    fmt,
    path::PathBuf,
    sync::{
        Arc, Condvar, Mutex, OnceLock,
        atomic::{AtomicBool, AtomicUsize, Ordering},
        mpsc::{Receiver, TrySendError},
    },
    time::{Duration, Instant},
};
#[cfg(any(not(unix), test))]
use std::{
    sync::mpsc::{Sender, SyncSender},
    thread::JoinHandle,
};

use serde_json::Value;

pub use self::commands::RuntimeCommandError;
#[cfg(test)]
use self::stdio::command_has_images;
#[cfg(not(unix))]
use self::worker::run_process_worker;
use self::worker::{ExitReport, ProcessControl};
#[cfg(test)]
use self::worker::{ProcessObservation, run_process_worker};
use super::{
    event_queue::{EventQueue, EventReceiver},
    lifecycle::RuntimeStatus,
    liveness_bridge::LivenessBridge,
};
#[cfg(test)]
use super::{
    lifecycle::{RuntimeStartError, RuntimeStopOutcome},
    transport::{count_stderr_records, send_until_reaped},
};
use crate::{
    domain::SessionId,
    pi::protocol::{DecodedRecord, MAX_IMAGE_RPC_RECORD_BYTES},
};

mod commands;
mod custody;
mod events;
mod identity;
mod shutdown;
mod start;
mod stdio;
mod worker;

/// Bounded capacity of one runtime's UI-to-process command queue.
const CHANNEL_CAPACITY: usize = 256;
const MAX_RUNTIME_SLOTS: usize = 256;

/// Separate residency allowance for events deferred by the identity handshake.
///
/// Parking an event must not spend the receiver's budget, and a large record
/// parked here still cannot exceed the size of one admitted record.
const DEFERRED_EVENT_BYTES: usize = MAX_IMAGE_RPC_RECORD_BYTES;

/// Grace period between closing Pi's command input and forcing a kill.
pub const GRACEFUL_STOP_TIMEOUT: Duration = Duration::from_millis(750);

/// Extra grace period after a forced kill before a blocking stop gives up.
pub const FORCED_STOP_TIMEOUT: Duration = Duration::from_millis(500);

/// How often the process worker re-checks exit, a stop request, or a lapsed deadline.
pub(super) const WORKER_POLL_INTERVAL: Duration = Duration::from_millis(20);

/// Upper bound for a caller-supplied kill deadline, so `Instant` math cannot overflow.
const MAX_KILL_AFTER: Duration = Duration::from_secs(600);

#[derive(Clone, Debug, PartialEq)]
pub enum RuntimeEventKind {
    Record(DecodedRecord),
    MalformedRecord { line: String, error: String },
    Stderr(String),
    Exited { code: Option<i32> },
}

#[derive(Clone, Debug, PartialEq)]
pub struct RuntimeEvent {
    pub observation: octarium_agent_protocol::AgentObservation,
    pub session_id: SessionId,
    pub generation: u64,
    pub kind: RuntimeEventKind,
}

impl RuntimeEvent {
    /// The residency this event charges against the shared receiver budget.
    ///
    /// Raw wire payloads are not retained here, so only the diagnostic text an
    /// event actually carries is charged. Records and exit notices defer to the
    /// producer that measured their source bytes.
    pub(super) fn diagnostic_bytes(&self) -> usize {
        match &self.kind {
            RuntimeEventKind::Stderr(line) => line.len(),
            RuntimeEventKind::MalformedRecord { line, error } => {
                line.len().saturating_add(error.len())
            }
            RuntimeEventKind::Record(_) | RuntimeEventKind::Exited { .. } => 0,
        }
    }
}

/// Wake a consumer after an event enters the bounded queue. Implementations
/// must return promptly (for example, try_send into a capacity-one wake queue)
/// and must not capture a strong UI entity or call GPUI from a producer thread.
pub type EventReadyWake = Arc<dyn Fn() + Send + Sync>;

#[derive(Clone)]
pub(crate) struct ReboundTarget {
    queue: Arc<EventQueue<RuntimeEvent>>,
    wake: Arc<Mutex<Option<EventReadyWake>>>,
    queue_response_pins: Arc<Mutex<HashMap<(SessionId, u64), usize>>>,
    producer_owner_alive: Arc<AtomicBool>,
    generation: u64,
}

#[derive(Clone)]
pub(super) struct EventSender {
    queue: Arc<EventQueue<RuntimeEvent>>,
    wake: Arc<Mutex<Option<EventReadyWake>>>,
    queue_response_pins: Arc<Mutex<HashMap<(SessionId, u64), usize>>>,
    producer_owner_alive: Arc<AtomicBool>,
    producer: octarium_agent_protocol::observation::ObservationProducer,
    logger: Option<octarium_logging::Logger>,
    rebind: Option<Arc<Mutex<Option<ReboundTarget>>>>,
    #[cfg(test)]
    emission_receipts: Option<Arc<EmissionReceipts>>,
}

#[cfg(test)]
#[derive(Debug)]
struct EmissionReceipts {
    send: SyncSender<(
        &'static str,
        octarium_logging::LogContext,
        octarium_logging::EmitOutcome,
    )>,
    overflow: AtomicBool,
}
#[cfg(test)]
impl EventSender {
    fn observe_emission(
        &self,
        event: &'static str,
        context: octarium_logging::LogContext,
        outcome: octarium_logging::EmitOutcome,
    ) {
        if let Some(receipts) = &self.emission_receipts
            && receipts.send.try_send((event, context, outcome)).is_err()
        {
            receipts.overflow.store(true, Ordering::Release);
        }
    }
}
impl fmt::Debug for EventSender {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("EventSender").finish_non_exhaustive()
    }
}

impl EventSender {
    pub(super) fn logger(&self) -> Option<&octarium_logging::Logger> {
        self.logger.as_ref()
    }
    fn rebound(&self) -> Option<ReboundTarget> {
        self.rebind
            .as_ref()
            .and_then(|slot| slot.lock().unwrap_or_else(|p| p.into_inner()).clone())
    }
    fn protects_generation(&self, id: &SessionId, generation: u64) -> bool {
        self.producer_owner_alive.load(Ordering::Acquire)
            && self
                .queue_response_pins
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .contains_key(&(id.clone(), generation))
    }
    pub(super) fn protects_response(&self, event: &RuntimeEvent) -> bool {
        if !matches!(
            &event.kind,
            RuntimeEventKind::Record(DecodedRecord::Response(_))
        ) {
            return false;
        }
        if let Some(target) = self.rebound() {
            return target.producer_owner_alive.load(Ordering::Acquire)
                && target
                    .queue_response_pins
                    .lock()
                    .unwrap_or_else(|p| p.into_inner())
                    .contains_key(&(event.session_id.clone(), target.generation));
        }
        self.protects_generation(&event.session_id, event.generation)
    }
    fn notify_target(wake: &Mutex<Option<EventReadyWake>>) {
        // Never invoke client code under the callback lock. Replacing or
        // removing a callback is safe even while a producer is notifying.
        let wake = wake
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .clone();
        if let Some(wake) = wake {
            wake();
        }
    }
    fn notify(&self) {
        Self::notify_target(&self.wake);
    }

    #[cfg(test)]
    fn send(
        &self,
        event: RuntimeEvent,
    ) -> std::result::Result<(), Box<std::sync::mpsc::SendError<RuntimeEvent>>> {
        let bytes = event.diagnostic_bytes();
        self.queue
            .send_blocking(event, bytes, |_| false)
            .map_err(Box::new)?;
        self.notify();
        Ok(())
    }

    pub(super) fn try_send(
        &self,
        mut event: RuntimeEvent,
    ) -> std::result::Result<(), Box<TrySendError<RuntimeEvent>>> {
        if let Some(target) = self.rebound() {
            event.generation = target.generation;
            let bytes = event.diagnostic_bytes();
            target.queue.try_send(event, bytes).map_err(Box::new)?;
            Self::notify_target(&target.wake);
            return Ok(());
        }
        let bytes = event.diagnostic_bytes();
        match self.queue.try_send(event, bytes) {
            Ok(()) => {
                self.notify();
                Ok(())
            }
            Err(TrySendError::Disconnected(mut event)) => {
                if let Some(target) = self.rebound() {
                    event.generation = target.generation;
                    let bytes = event.diagnostic_bytes();
                    target.queue.try_send(event, bytes).map_err(Box::new)?;
                    Self::notify_target(&target.wake);
                    return Ok(());
                }
                Err(Box::new(TrySendError::Disconnected(event)))
            }
            Err(error) => Err(Box::new(error)),
        }
    }

    /// Enqueue once the consumer makes space, waiting on the queue instead of a
    /// timer. `bytes` is the charge the caller measured for this event; `abort`
    /// is re-evaluated whenever space frees or the process is reaped. Unlike
    /// [`Self::try_send`] this path may block, so it is only used by producers
    /// (pipe readers) and never by a caller on a UI thread.
    #[cfg(any(not(unix), test))]
    pub(super) fn send_blocking(
        &self,
        mut event: RuntimeEvent,
        bytes: usize,
        mut abort: impl FnMut(&RuntimeEvent) -> bool,
    ) -> bool {
        let is_history_reply = matches!(
            &event.kind,
            RuntimeEventKind::Record(DecodedRecord::Response(reply))
                if reply.id.is_some() && reply.command.as_deref() == Some("get_entries")
        );
        if let Some(target) = self.rebound() {
            event.generation = target.generation;
            if target
                .queue
                .send_blocking_with_history_reserve(event, bytes, is_history_reply, abort)
                .is_err()
            {
                return false;
            }
            Self::notify_target(&target.wake);
            return true;
        }
        match self.queue.send_blocking_with_history_reserve(
            event,
            bytes,
            is_history_reply,
            &mut abort,
        ) {
            Ok(()) => {
                self.notify();
                true
            }
            Err(std::sync::mpsc::SendError(mut event)) => {
                if let Some(target) = self.rebound() {
                    event.generation = target.generation;
                    if target
                        .queue
                        .send_blocking_with_history_reserve(event, bytes, is_history_reply, abort)
                        .is_err()
                    {
                        return false;
                    }
                    Self::notify_target(&target.wake);
                    return true;
                }
                false
            }
        }
    }

    #[cfg(unix)]
    pub(super) async fn send_async(
        &self,
        mut event: RuntimeEvent,
        bytes: usize,
        mut abort: impl FnMut(&RuntimeEvent) -> bool,
    ) -> bool {
        let is_history_reply = matches!(
            &event.kind,
            RuntimeEventKind::Record(DecodedRecord::Response(reply))
                if reply.id.is_some() && reply.command.as_deref() == Some("get_entries")
        );
        if let Some(target) = self.rebound() {
            event.generation = target.generation;
            if target
                .queue
                .send_async_with_history_reserve(event, bytes, is_history_reply, abort)
                .await
                .is_err()
            {
                return false;
            }
            Self::notify_target(&target.wake);
            return true;
        }
        match self
            .queue
            .send_async_with_history_reserve(event, bytes, is_history_reply, &mut abort)
            .await
        {
            Ok(()) => {
                self.notify();
                true
            }
            Err(std::sync::mpsc::SendError(mut event)) => {
                if let Some(target) = self.rebound() {
                    event.generation = target.generation;
                    if target
                        .queue
                        .send_async_with_history_reserve(event, bytes, is_history_reply, abort)
                        .await
                        .is_err()
                    {
                        return false;
                    }
                    Self::notify_target(&target.wake);
                    return true;
                }
                false
            }
        }
    }

    /// Release producers waiting on a full queue so they can re-evaluate their
    /// abort predicate. Called when this generation's process is reaped.
    pub(super) fn wake_producers(&self) {
        self.queue.wake_producers();
        if let Some(target) = self.rebound() {
            target.queue.wake_producers();
        }
    }
}

fn standalone_runtime() -> &'static tokio::runtime::Handle {
    static RUNTIME: OnceLock<tokio::runtime::Runtime> = OnceLock::new();
    RUNTIME
        .get_or_init(|| {
            tokio::runtime::Builder::new_multi_thread()
                .worker_threads(1)
                .thread_name("octarium-pi-tasks")
                .enable_all()
                .build()
                .expect("octarium-pi Tokio runtime must start")
        })
        .handle()
}

#[derive(Debug)]
pub(super) struct AsyncTaskHandle {
    handle: tokio::task::JoinHandle<()>,
    done: Arc<(Mutex<bool>, Condvar)>,
}

pub(super) fn spawn_task<F>(runtime: &tokio::runtime::Handle, future: F) -> AsyncTaskHandle
where
    F: std::future::Future<Output = ()> + Send + 'static,
{
    let done = Arc::new((Mutex::new(false), Condvar::new()));
    let task_done = Arc::clone(&done);
    let handle = runtime.spawn(async move {
        struct Guard(Arc<(Mutex<bool>, Condvar)>);
        impl Drop for Guard {
            fn drop(&mut self) {
                *self.0.0.lock().unwrap_or_else(|p| p.into_inner()) = true;
                self.0.1.notify_all();
            }
        }
        let _guard = Guard(task_done);
        future.await;
    });
    AsyncTaskHandle { handle, done }
}

#[derive(Debug)]
pub(super) enum WorkerHandle {
    #[cfg(any(not(unix), test))]
    Thread(JoinHandle<()>),
    Task(AsyncTaskHandle),
}

impl WorkerHandle {
    pub(super) fn is_finished(&self) -> bool {
        match self {
            #[cfg(any(not(unix), test))]
            Self::Thread(handle) => handle.is_finished(),
            Self::Task(handle) => {
                *handle.done.0.lock().unwrap_or_else(|p| p.into_inner())
                    || handle.handle.is_finished()
            }
        }
    }

    fn wait_until(&self, deadline: Instant) -> bool {
        match self {
            #[cfg(any(not(unix), test))]
            Self::Thread(handle) => handle.is_finished(),
            Self::Task(handle) => {
                let remaining = deadline.saturating_duration_since(Instant::now());
                let guard = handle.done.0.lock().unwrap_or_else(|p| p.into_inner());
                let (guard, _) = handle
                    .done
                    .1
                    .wait_timeout_while(guard, remaining, |done| {
                        !*done && !handle.handle.is_finished()
                    })
                    .unwrap_or_else(|p| p.into_inner());
                *guard || handle.handle.is_finished()
            }
        }
    }

    pub(super) fn join(self) -> std::thread::Result<()> {
        match self {
            #[cfg(any(not(unix), test))]
            Self::Thread(handle) => handle.join(),
            Self::Task(handle) => {
                let guard = handle.done.0.lock().unwrap_or_else(|p| p.into_inner());
                let guard = handle
                    .done
                    .1
                    .wait_while(guard, |done| !*done && !handle.handle.is_finished())
                    .unwrap_or_else(|p| p.into_inner());
                if *guard {
                    Ok(())
                } else {
                    Err(Box::new("Pi async task ended abnormally"))
                }
            }
        }
    }
}

#[derive(Debug)]
enum CommandSender {
    #[cfg(any(not(unix), test))]
    Sync(SyncSender<Value>),
    #[cfg(unix)]
    Async(tokio::sync::mpsc::Sender<Value>),
}

impl CommandSender {
    fn try_send(&self, command: Value) -> std::result::Result<(), TrySendError<Value>> {
        match self {
            #[cfg(any(not(unix), test))]
            Self::Sync(sender) => sender.try_send(command),
            #[cfg(unix)]
            Self::Async(sender) => sender.try_send(command).map_err(|error| match error {
                tokio::sync::mpsc::error::TrySendError::Full(value) => TrySendError::Full(value),
                tokio::sync::mpsc::error::TrySendError::Closed(value) => {
                    TrySendError::Disconnected(value)
                }
            }),
        }
    }
}

#[derive(Debug)]
enum ControlSender {
    #[cfg(any(not(unix), test))]
    Sync(Sender<ProcessControl>),
    #[cfg(unix)]
    Async(tokio::sync::mpsc::UnboundedSender<ProcessControl>),
}

impl ControlSender {
    fn send(&self, control: ProcessControl) -> Result<(), ()> {
        match self {
            #[cfg(any(not(unix), test))]
            Self::Sync(sender) => sender.send(control).map_err(|_| ()),
            #[cfg(unix)]
            Self::Async(sender) => sender.send(control).map_err(|_| ()),
        }
    }
}

/// Background process owner for one Pi runtime.
///
/// The worker owns the child process, so shutdown never depends on a dropped
/// handle: it observes exit, honors a graceful deadline, and kills a process
/// that ignores closed input.
struct RuntimeWorker {
    done_rx: Receiver<ExitReport>,
    report: Option<ExitReport>,
    reaped: Arc<AtomicBool>,
    dropped_output: Arc<AtomicUsize>,
    handle: Option<WorkerHandle>,
    readers: Vec<WorkerHandle>,
    writer: Option<WorkerHandle>,
}

impl fmt::Debug for RuntimeWorker {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RuntimeWorker")
            .field("attached", &self.handle.is_some())
            .finish_non_exhaustive()
    }
}

impl RuntimeWorker {
    /// Wait up to `timeout` for confirmed OS exit and reap.
    fn wait(&mut self, timeout: Duration) -> Option<ExitReport> {
        if self.report.is_none() {
            self.report = self.done_rx.recv_timeout(timeout).ok();
        }
        self.report
    }

    fn finished_without_consuming(&self) -> bool {
        self.reaped.load(Ordering::Acquire)
    }

    fn take_report(&mut self) -> Option<ExitReport> {
        self.report.take().or_else(|| self.done_rx.try_recv().ok())
    }

    fn io_finished(&self) -> bool {
        self.readers.iter().all(WorkerHandle::is_finished)
            && self.writer.as_ref().is_none_or(WorkerHandle::is_finished)
    }

    fn wait_io_finished(&self, deadline: Instant) {
        for reader in &self.readers {
            if !reader.is_finished() && Instant::now() < deadline {
                let _ = reader.wait_until(deadline);
            }
        }
        if let Some(writer) = &self.writer
            && !writer.is_finished()
            && Instant::now() < deadline
        {
            let _ = writer.wait_until(deadline);
        }
        while !self.io_finished() && Instant::now() < deadline {
            std::thread::sleep(WORKER_POLL_INTERVAL);
        }
    }

    fn join(&mut self) {
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
        for reader in self.readers.drain(..) {
            let _ = reader.join();
        }
        if let Some(writer) = self.writer.take() {
            let _ = writer.join();
        }
    }
}

struct RuntimeHandle {
    generation: u64,
    events: EventSender,
    command_tx: CommandSender,
    command_capacity: usize,
    control_tx: ControlSender,
    worker: RuntimeWorker,
    hosted: Option<Arc<dyn octarium_agent_protocol::process_host::HostedProcess>>,
    workspace: PathBuf,
    bridge_dir: Option<PathBuf>,
}

impl fmt::Debug for RuntimeHandle {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RuntimeHandle")
            .field("generation", &self.generation)
            .field("events", &self.events)
            .field("command_tx", &self.command_tx)
            .field("command_capacity", &self.command_capacity)
            .field("control_tx", &self.control_tx)
            .field("worker", &self.worker)
            .field("supervised", &self.hosted.is_some())
            .field("workspace", &self.workspace)
            .field("bridge_dir", &self.bridge_dir)
            .finish()
    }
}

#[derive(Debug)]
struct StoppingRuntime {
    generation: u64,
    events: EventSender,
    /// True only when a naturally exited generation still owes Exited delivery.
    deliver_exit: bool,
    control_tx: ControlSender,
    worker: RuntimeWorker,
}

impl From<RuntimeHandle> for StoppingRuntime {
    fn from(handle: RuntimeHandle) -> Self {
        let RuntimeHandle {
            generation,
            events,
            command_tx,
            control_tx,
            worker,
            ..
        } = handle;
        // Closing the queue is asynchronous: buffered writes may still keep
        // stdin open or block the writer until the child exits.
        drop(command_tx);
        Self {
            generation,
            events,
            deliver_exit: false,
            control_tx,
            worker,
        }
    }
}

#[derive(Clone, Default)]
struct ProcessHostSlot(Option<Arc<dyn octarium_agent_protocol::process_host::ProcessHost>>);

impl fmt::Debug for ProcessHostSlot {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_tuple("ProcessHostSlot")
            .field(&self.0.is_some())
            .finish()
    }
}

#[derive(Debug)]
pub struct RuntimeSupervisor {
    pi_path: PathBuf,
    shared_runtime: bool,
    task_runtime: Option<tokio::runtime::Handle>,
    process_host: ProcessHostSlot,
    #[cfg(test)]
    resolved_runtime: Option<crate::runtime::ResolvedRuntime>,
    liveness_bridge: Option<Arc<LivenessBridge>>,
    runtimes: HashMap<SessionId, RuntimeHandle>,
    /// Reservations for processes not yet reaped OR whose readers have not
    /// finished delivering records. No-poll callers receive Stopping on restart
    /// rather than accumulating I/O threads or losing already-read records.
    /// MAX_RUNTIME_SLOTS bounds outstanding reservations across sessions.
    stopping: HashMap<SessionId, StoppingRuntime>,
    generations: HashMap<SessionId, u64>,
    pending: HashMap<(SessionId, String), String>,
    pub(crate) agent_pending: HashMap<(SessionId, u64, String), String>,
    pub(crate) native_sessions:
        HashMap<(SessionId, u64), octarium_agent_protocol::NativeSessionIdentity>,
    deferred_events: std::collections::VecDeque<(RuntimeEvent, usize)>,
    /// Sum of the charges of the deferred events; kept in step with the deque by
    /// `defer_runtime_event` and `pop_deferred_runtime_event`.
    deferred_event_bytes: usize,
    next_request_id: u64,
    event_tx: EventSender,
    event_rx: EventReceiver<RuntimeEvent>,
    /// At most two undelivered events per session: an optional truncation
    /// diagnostic followed by Exited. A replacement supersedes its old events;
    /// other sessions retain theirs until poll/release. MAX_RUNTIME_SLOTS caps
    /// the number of sessions and outstanding I/O threads.
    completions: HashMap<SessionId, Vec<RuntimeEvent>>,
    /// Reserved before destructive effects. A true barrier is written only by
    /// poll after actual reader/writer join and draining their shared receiver.
    queue_response_custody: HashMap<(SessionId, u64), bool>,
    /// One-shot binding consumed by the next start, including failure paths.
    next_session_identity: Option<(SessionId, octarium_logging::LogContext)>,
}

impl RuntimeSupervisor {
    pub fn new(pi_path: impl Into<PathBuf>) -> Self {
        let queue = Arc::new(EventQueue::with_history_reserve(
            CHANNEL_CAPACITY,
            MAX_IMAGE_RPC_RECORD_BYTES,
            4,
            MAX_IMAGE_RPC_RECORD_BYTES,
        ));
        Self {
            pi_path: pi_path.into(),
            shared_runtime: false,
            task_runtime: None,
            process_host: ProcessHostSlot::default(),
            #[cfg(test)]
            resolved_runtime: None,
            liveness_bridge: None,
            runtimes: HashMap::new(),
            stopping: HashMap::new(),
            generations: HashMap::new(),
            pending: HashMap::new(),
            agent_pending: HashMap::new(),
            native_sessions: HashMap::new(),
            deferred_events: Default::default(),
            deferred_event_bytes: 0,
            next_request_id: 1,
            event_tx: EventSender {
                producer_owner_alive: Arc::new(AtomicBool::new(true)),
                producer: Default::default(),
                logger: None,
                rebind: None,
                #[cfg(test)]
                emission_receipts: None,
                queue_response_pins: Default::default(),
                queue: Arc::clone(&queue),
                wake: Arc::new(Mutex::new(None)),
            },
            event_rx: EventReceiver::new(queue),
            completions: HashMap::new(),
            queue_response_custody: HashMap::new(),
            next_session_identity: None,
        }
    }

    /// Production construction remains lazy until actual prompt startup.
    pub fn with_shared_runtime() -> Self {
        let mut supervisor = Self::new("pi");
        supervisor.shared_runtime = true;
        supervisor
    }

    /// Share the caller's Tokio runtime for Pi child stdio and process supervision tasks.
    pub fn with_runtime(mut self, runtime: tokio::runtime::Handle) -> Self {
        self.task_runtime = Some(runtime);
        self
    }

    /// Delegate Pi subprocess custody to an external [`octarium_agent_protocol::process_host::ProcessHost`].
    pub fn with_process_host(
        mut self,
        host: Arc<dyn octarium_agent_protocol::process_host::ProcessHost>,
    ) -> Self {
        self.process_host = ProcessHostSlot(Some(host));
        self
    }

    fn task_runtime(&self) -> &tokio::runtime::Handle {
        self.task_runtime
            .as_ref()
            .unwrap_or_else(|| standalone_runtime())
    }

    pub fn set_logger(&mut self, logger: Option<octarium_logging::Logger>) {
        self.event_tx.logger = logger;
    }

    /// Logging-only canonical identity for the next matching start; no authority.
    pub fn bind_session_identity(
        &mut self,
        session: &SessionId,
        context: octarium_logging::LogContext,
    ) {
        self.next_session_identity = Some((session.clone(), context.session_identity()));
    }

    /// A rejected neutral launch never reaches start_selected's one-shot take.
    pub(crate) fn abandon_start_identity(&mut self) {
        self.next_session_identity.take();
    }

    fn session_events(&self, id: &SessionId) -> &EventSender {
        self.runtimes
            .get(id)
            .map(|h| &h.events)
            .or_else(|| self.stopping.get(id).map(|h| &h.events))
            .unwrap_or(&self.event_tx)
    }

    /// Park one received event with the charge its producer admitted it under.
    ///
    /// The receiver hands over only an event the caller already admitted against
    /// both allowances, so a violation here is a caller bug rather than input.
    fn defer_runtime_event(&mut self, event: RuntimeEvent, bytes: usize) {
        assert!(
            self.deferred_events.len() < CHANNEL_CAPACITY,
            "a deferred event must be admitted by the caller's count allowance"
        );
        assert!(
            bytes <= DEFERRED_EVENT_BYTES - self.deferred_event_bytes,
            "a deferred event must be admitted by the caller's byte allowance"
        );
        self.deferred_events.push_back((event, bytes));
        self.deferred_event_bytes += bytes;
    }

    /// Remove the oldest deferred event with the charge it was admitted under,
    /// debiting exactly that charge once.
    fn pop_deferred_runtime_event(&mut self) -> Option<(RuntimeEvent, usize)> {
        let (event, bytes) = self.deferred_events.pop_front()?;
        self.deferred_event_bytes -= bytes;
        Some((event, bytes))
    }

    pub fn default_pi_path() -> PathBuf {
        std::env::var_os("MORINO_PI_PATH")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("pi"))
    }

    /// Replace or remove the event-ready wake shared by existing and future
    /// producer clones. A wake means an enqueue succeeded, not that poll will
    /// return a live-generation event; the consumer must still call poll.
    /// A callback already cloned by a concurrent producer may run once after
    /// replacement. Keep callbacks nonblocking; use a coalescing wake channel.
    pub fn set_event_ready_wake(&mut self, wake: Option<EventReadyWake>) {
        *self
            .event_tx
            .wake
            .lock()
            .unwrap_or_else(|poison| poison.into_inner()) = wake;
    }

    pub fn status(&self, session_id: &SessionId) -> RuntimeStatus {
        if let Some(handle) = self.stopping.get(session_id) {
            RuntimeStatus::Stopping {
                generation: handle.generation,
            }
        } else if let Some(handle) = self.runtimes.get(session_id) {
            if handle.worker.reaped.load(Ordering::Acquire) {
                RuntimeStatus::Stopping {
                    generation: handle.generation,
                }
            } else {
                RuntimeStatus::Running {
                    generation: handle.generation,
                }
            }
        } else {
            RuntimeStatus::NotRunning
        }
    }

    pub fn is_running(&self, session_id: &SessionId) -> bool {
        matches!(self.status(session_id), RuntimeStatus::Running { .. })
    }

    pub(crate) fn has_pending_exit(&self, session_id: &SessionId, generation: u64) -> bool {
        self.status(session_id) == RuntimeStatus::Stopping { generation }
            || self.deferred_events.iter().any(|(event, _)| {
                event.session_id == *session_id
                    && event.generation == generation
                    && matches!(event.kind, RuntimeEventKind::Exited { .. })
            })
    }

    pub(crate) fn clone_for_prepare(
        &self,
        logger: Option<octarium_logging::Logger>,
        identity: Option<(SessionId, octarium_logging::LogContext)>,
    ) -> (Self, Arc<Mutex<Option<ReboundTarget>>>) {
        let mut temp = Self::new(self.pi_path.clone());
        temp.shared_runtime = self.shared_runtime;
        temp.task_runtime = self.task_runtime.clone();
        temp.process_host = self.process_host.clone();
        #[cfg(test)]
        {
            temp.resolved_runtime = self.resolved_runtime.clone();
        }
        temp.liveness_bridge = self.liveness_bridge.clone();
        temp.event_tx.logger = logger.or_else(|| self.event_tx.logger.clone());
        let rebind = Arc::new(Mutex::new(None));
        temp.event_tx.rebind = Some(Arc::clone(&rebind));
        if let Some((session, context)) = identity.or_else(|| self.next_session_identity.clone()) {
            temp.bind_session_identity(&session, context);
        }
        (temp, rebind)
    }

    pub(crate) fn install_prepared(
        &mut self,
        session_id: SessionId,
        mut temp: Self,
        native: octarium_agent_protocol::NativeSessionIdentity,
        rebind: &Mutex<Option<ReboundTarget>>,
    ) -> Result<octarium_agent_protocol::AgentStartResult, octarium_agent_protocol::AgentStartError>
    {
        self.abandon_start_identity();
        self.retire_exited(&session_id);
        self.reap_stopping();
        if let Some(handle) = self.stopping.get(&session_id) {
            let _ = temp.stop(&session_id, Duration::from_millis(300));
            return Err(octarium_agent_protocol::AgentStartError::Stopping {
                session_id,
                generation: handle.generation,
            });
        }
        if let Some(handle) = self.runtimes.get(&session_id) {
            let _ = temp.stop(&session_id, Duration::from_millis(300));
            if handle.worker.finished_without_consuming() {
                return Err(octarium_agent_protocol::AgentStartError::Stopping {
                    session_id,
                    generation: handle.generation,
                });
            }
            if let Some(existing) = self
                .native_sessions
                .get(&(session_id.clone(), handle.generation))
            {
                return Ok(octarium_agent_protocol::AgentStartResult::new(
                    handle.generation,
                    existing.clone(),
                ));
            }
            return Err(octarium_agent_protocol::AgentStartError::Stopping {
                session_id,
                generation: handle.generation,
            });
        }
        let occupied = self.runtimes.len() + self.stopping.len() + self.completions.len()
            - usize::from(self.completions.contains_key(&session_id));
        if occupied >= MAX_RUNTIME_SLOTS {
            let _ = temp.stop(&session_id, Duration::from_millis(300));
            return Err(octarium_agent_protocol::AgentStartError::Capacity {
                capacity: MAX_RUNTIME_SLOTS,
            });
        }
        let Some(mut handle) = temp.runtimes.remove(&session_id) else {
            let _ = temp.stop(&session_id, Duration::from_millis(300));
            return Err(octarium_agent_protocol::AgentStartError::Transport {
                detail: "Prepared Pi runtime exited before installation".into(),
                phase: "handshake",
                reason: "exited",
            });
        };
        let generation = self.generations.get(&session_id).copied().unwrap_or(0) + 1;
        self.generations.insert(session_id.clone(), generation);
        *rebind.lock().unwrap_or_else(|p| p.into_inner()) = Some(ReboundTarget {
            queue: Arc::clone(&self.event_tx.queue),
            wake: Arc::clone(&self.event_tx.wake),
            queue_response_pins: Arc::clone(&self.event_tx.queue_response_pins),
            producer_owner_alive: Arc::clone(&self.event_tx.producer_owner_alive),
            generation,
        });
        temp.event_rx.close();
        if self.liveness_bridge.is_none() {
            self.liveness_bridge = temp.liveness_bridge.take();
        }
        let mut transferred = false;
        while let Some((mut event, bytes)) = temp.pop_deferred_runtime_event() {
            event.generation = generation;
            self.defer_runtime_event(event, bytes);
            transferred = true;
        }
        while let Ok(Some((mut event, bytes))) = temp.event_rx.try_recv_if(|_, _| true) {
            event.generation = generation;
            self.defer_runtime_event(event, bytes);
            transferred = true;
        }
        handle.generation = generation;
        handle.events = self.event_tx.clone();
        self.completions.remove(&session_id);
        self.runtimes.insert(session_id.clone(), handle);
        self.agent_pending
            .retain(|(session, live, _), _| session != &session_id || *live == generation);
        self.native_sessions
            .retain(|(session, _), _| session != &session_id);
        self.native_sessions
            .insert((session_id, generation), native.clone());
        if transferred {
            self.event_tx.notify();
        }
        Ok(octarium_agent_protocol::AgentStartResult::new(
            generation, native,
        ))
    }
}

pub(crate) struct PreparedPi {
    pub(crate) session: SessionId,
    pub(crate) supervisor: Option<RuntimeSupervisor>,
    pub(crate) native: octarium_agent_protocol::NativeSessionIdentity,
    pub(crate) rebind: Arc<Mutex<Option<ReboundTarget>>>,
}

impl Drop for PreparedPi {
    fn drop(&mut self) {
        if let Some(mut supervisor) = self.supervisor.take() {
            let _ = supervisor.stop(&self.session, Duration::from_millis(300));
        }
    }
}

impl Drop for RuntimeSupervisor {
    fn drop(&mut self) {
        // Whole service lifetime end only. This atomic never settles a queue
        // operation and is unrelated to dropping an observer or tab. It lets
        // inherited idle pipes leave without a blocking destructor/join.
        self.event_tx
            .producer_owner_alive
            .store(false, Ordering::Release);
        // Release any producer parked on a full queue so its reader thread can
        // finish instead of waiting for a consumer that no longer exists.
        self.event_rx.close();
    }
}

#[cfg(test)]
mod tests;
