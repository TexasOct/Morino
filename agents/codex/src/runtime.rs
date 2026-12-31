//! Bounded ownership, enqueue wake, nonblocking drain and physical stop.
use std::{
    any::Any,
    collections::{HashMap, HashSet, VecDeque},
    path::{Path, PathBuf},
    sync::{
        Arc, Condvar, Mutex, OnceLock,
        atomic::{AtomicBool, AtomicU64, Ordering},
        mpsc,
    },
    time::{Duration, Instant},
};

use morino_agent_protocol::{
    AgentCommandError, AgentEnvelope, AgentEvent, AgentLaunchRequest, AgentResponse,
    AgentRuntimeHost, AgentStartError, AgentStartResult, AgentStatus, AgentStopOutcome, AgentWake,
    AvailableModel, Capability, ExtensionReply, Generation, ModelCapabilities, ModelCatalog,
    ModelDefaults, NativeSessionIdentity, PreparedStart, Receipt, ResponsePayload, SessionIntent,
    SessionOperation, StartPreparation, SubagentAction, SubagentObserver, ThinkingLevel,
    intent::ExtensionAnswer,
    observation::{ObservationOrigin, ObservationProducer},
};
use morino_domain::{
    SessionId,
    session::{
        event::SessionEvent,
        permission::PermissionConsumer,
        subagents::{
            SubagentInspectionRequest,
            observation::{ObservationInspectRequest, ObservationSteerRequest},
        },
    },
};
use morino_logging::LogContext;
use morino_sync::PoisonExt;
use serde_json::Value;
use tokio::task::JoinHandle;

use crate::{CodexConfig, MAX_PROMPT_BYTES};

#[cfg(unix)]
mod worker;
#[cfg(test)]
mod tests;

pub(crate) fn model_catalog(
    mut config: CodexConfig,
    workspace: &Path,
) -> Result<ModelCatalog, String> {
    let workspace_write = config.workspace_write;
    config.catalog_only = true;
    let timeout = config.startup_timeout;
    let mut host = CodexHost::new(config);
    let (tx, rx) = mpsc::channel();
    host.set_event_ready_wake(Some(Arc::new(move || {
        let _ = tx.send(());
    })));
    let id = SessionId::new("codex-model-catalog");
    host.start_catalog(AgentLaunchRequest::new(id.clone(), workspace))?;
    let result = (|| {
        let receipt = host
            .send(&id, SessionIntent::ReadModels)
            .map_err(|error| error.to_string())?;
        let deadline = Instant::now() + timeout;
        loop {
            for event in host.poll() {
                if let AgentEvent::Response(response) = event.kind
                    && response.id.as_deref() == Some(receipt.as_str())
                {
                    return match response.payload {
                        ResponsePayload::Models(Ok(models)) => Ok(models),
                        ResponsePayload::Models(Err(error)) => Err(error),
                        _ => Err(response
                            .error
                            .unwrap_or("Codex model discovery failed".into())),
                    };
                }
            }
            if Instant::now() >= deadline {
                return Err("Codex model discovery timed out".into());
            }
            let _ = rx.recv_timeout(deadline.saturating_duration_since(Instant::now()));
        }
    })();
    let stop = host.stop(&id, Duration::from_secs(1));
    if !stop.is_terminal() {
        return Err("Codex model discovery shutdown is unresolved".into());
    }
    let models = result?;
    let capabilities = models
        .iter()
        .filter_map(|model| {
            let levels = model
                .metadata
                .get("supportedReasoningEfforts")?
                .as_array()?
                .iter()
                .filter_map(|effort| effort["reasoningEffort"].as_str().map(ThinkingLevel::from))
                .collect::<Vec<_>>();
            let default = model
                .metadata
                .get("defaultReasoningEffort")?
                .as_str()
                .map(ThinkingLevel::from)?;
            Some(ModelCapabilities {
                model: model.identity(),
                levels,
                default_thinking: default.clone(),
                continuation_thinking: default,
                virtual_model: false,
            })
        })
        .collect();
    let default = models
        .iter()
        .find(|model| model.metadata.get("isDefault").and_then(Value::as_bool) == Some(true));
    Ok(ModelCatalog {
        default: ModelDefaults {
            model: default.map(AvailableModel::identity),
            thinking: default
                .and_then(|model| model.metadata.get("defaultReasoningEffort"))
                .and_then(Value::as_str)
                .map(Into::into),
        },
        models,
        capabilities,
        session_options: vec![crate::permission_option(workspace_write)],
    })
}

/// Short-lived, initialized read-only RPC connection. Never starts/resumes a thread.
pub(crate) struct CatalogConnection {
    host: CodexHost,
    session: SessionId,
    pub(crate) home: PathBuf,
}
impl CatalogConnection {
    pub(crate) fn open(
        mut config: CodexConfig,
        workspace: &Path,
        home: Option<&Path>,
    ) -> Result<Self, String> {
        config.catalog_only = true;
        config.native_home = home.map(Into::into);
        let mut host = CodexHost::new(config);
        let session = SessionId::new_provisional();
        let actual = host.start_catalog(AgentLaunchRequest::new(session.clone(), workspace))?;
        if home.is_some_and(|expected| expected != actual) {
            let _ = host.stop(&session, Duration::from_secs(1));
            return Err("Codex catalog native authority changed".into());
        }
        Ok(Self {
            host,
            session,
            home: actual,
        })
    }
    pub(crate) fn request(&mut self, method: &'static str, params: Value) -> Result<Value, String> {
        if !matches!(
            method,
            "thread/list" | "thread/read" | "thread/turns/list" | "thread/items/list"
        ) {
            return Err("Unsupported read-only Codex catalog method".into());
        }
        let (reply, response) = mpsc::sync_channel(1);
        let handle = self
            .host
            .handles
            .get_mut(&self.session)
            .ok_or("Codex catalog disconnected")?;
        handle
            .catalog_requests
            .try_send(CatalogRequest {
                method,
                params,
                reply,
            })
            .map_err(|_| "Codex catalog request admission failed")?;
        handle.signal();
        response
            .recv_timeout(Duration::from_secs(30))
            .map_err(|_| "Codex catalog response timed out")?
    }
    pub(crate) fn close(mut self) -> Result<(), String> {
        if self
            .host
            .stop(&self.session, Duration::from_secs(1))
            .is_terminal()
        {
            Ok(())
        } else {
            Err("Codex catalog shutdown is unresolved".into())
        }
    }
}

const EVENT_CAPACITY: usize = 1024;
const EVENT_BYTES: usize = 32 * 1024 * 1024;
const COMMAND_CAPACITY: usize = 64;
// Limits apply before channel admission/JSON allocation, not only at write time.

struct ByteCounter {
    count: usize,
    limit: usize,
}

impl std::fmt::Write for ByteCounter {
    fn write_str(&mut self, s: &str) -> std::fmt::Result {
        let next = self.count.saturating_add(s.len());
        if next >= self.limit {
            self.count = self.limit;
            Err(std::fmt::Error)
        } else {
            self.count = next;
            Ok(())
        }
    }
}

fn estimate_event_bytes(kind: &AgentEvent) -> usize {
    use std::fmt::Write as _;
    let mut counter = ByteCounter {
        count: 0,
        limit: EVENT_BYTES,
    };
    let _ = write!(&mut counter, "{kind:?}");
    counter.count
}

/// Eviction tier for queued events when the bounded sink is full.
/// `None` marks lifecycle/control/response events that must never be dropped.
fn event_eviction_tier(kind: &AgentEvent) -> Option<u8> {
    match kind {
        AgentEvent::Response(_)
        | AgentEvent::Exited { .. }
        | AgentEvent::PermissionRequested(_)
        | AgentEvent::PermissionSettled { .. }
        | AgentEvent::PromptDispatched { .. }
        | AgentEvent::SelectionChanged(_)
        | AgentEvent::CommandsChanged(_)
        | AgentEvent::QueueStateChanged(_) => None,
        AgentEvent::Diagnostic(_)
        | AgentEvent::Stderr(_)
        | AgentEvent::Unknown { .. }
        | AgentEvent::MalformedRecord { .. }
        | AgentEvent::ForeignSession => Some(0),
        AgentEvent::HistoryEntryUpdated(_) | AgentEvent::HistoryBootstrapEntryUpdated(_) => Some(1),
        AgentEvent::Session(session_event) => match session_event {
            SessionEvent::AgentStart
            | SessionEvent::AgentEnd { .. }
            | SessionEvent::AgentSettled
            | SessionEvent::TurnStart
            | SessionEvent::TurnEnd { .. }
            | SessionEvent::RetryStart { .. }
            | SessionEvent::RetryEnd { .. }
            | SessionEvent::CompactionObserved { .. }
            | SessionEvent::CompactionStart { .. }
            | SessionEvent::CompactionEnd { .. }
            | SessionEvent::ExtensionRequest(_)
            | SessionEvent::ExtensionRequestResolved { .. }
            | SessionEvent::SessionInfoChanged { .. }
            | SessionEvent::ThinkingLevelChanged { .. }
            | SessionEvent::Subagents(_)
            | SessionEvent::SessionLiveness(_) => None,
            SessionEvent::MessageUpdate { .. }
            | SessionEvent::ToolUpdate { .. }
            | SessionEvent::ToolOutputUpdated { .. }
            | SessionEvent::ToolPresentationUpdated { .. }
            | SessionEvent::BashUpdate { .. }
            | SessionEvent::Diagnostic { .. }
            | SessionEvent::ExtensionNotification { .. }
            | SessionEvent::ExtensionStatus { .. }
            | SessionEvent::ExtensionWidget { .. }
            | SessionEvent::ExtensionTitle { .. }
            | SessionEvent::ExtensionEditorText { .. }
            | SessionEvent::ExtensionError { .. }
            | SessionEvent::Unknown { .. } => Some(0),
            _ => Some(1),
        },
    }
}

fn evict_buffered(events: &mut Vec<(AgentEnvelope, bool)>, reserved: usize, needed_slots: usize) {
    while events.len() + reserved + needed_slots > EVENT_CAPACITY {
        let index = events
            .iter()
            .position(|(env, res)| !*res && event_eviction_tier(&env.kind) == Some(0))
            .or_else(|| {
                events
                    .iter()
                    .position(|(env, res)| !*res && event_eviction_tier(&env.kind) == Some(1))
            });
        let Some(index) = index else {
            break;
        };
        events.remove(index);
    }
}

struct QueuedEvent {
    envelope: AgentEnvelope,
    bytes: usize,
    reserved: bool,
}

#[derive(Default)]
struct Queue {
    events: VecDeque<QueuedEvent>,
    bytes: usize,
    reserved: usize,
}

impl Queue {
    fn non_reserved_bytes(&self) -> usize {
        self.events
            .iter()
            .filter(|entry| !entry.reserved)
            .map(|entry| entry.bytes)
            .fold(0usize, usize::saturating_add)
    }

    fn evict_one(&mut self, tier: u8) -> bool {
        let Some(index) = self
            .events
            .iter()
            .position(|entry| !entry.reserved && event_eviction_tier(&entry.envelope.kind) == Some(tier))
        else {
            return false;
        };
        if let Some(removed) = self.events.remove(index) {
            self.bytes = self.bytes.saturating_sub(removed.bytes);
            return true;
        }
        false
    }

    fn evict_for_reserve(&mut self, count: usize) {
        let budget = self.reserved.saturating_add(count).saturating_mul(4096);
        while self.events.len() + self.reserved + count > EVENT_CAPACITY
            || self.non_reserved_bytes().saturating_add(budget) > EVENT_BYTES
        {
            if !(self.evict_one(0) || self.evict_one(1)) {
                break;
            }
        }
    }

    fn evict_for_push(&mut self, needed_slots: usize, needed_bytes: usize, reserved_budget: usize) {
        while self.events.len() + self.reserved + needed_slots > EVENT_CAPACITY
            || self
                .bytes
                .saturating_add(needed_bytes)
                .saturating_add(reserved_budget)
                > EVENT_BYTES
        {
            if !(self.evict_one(0) || self.evict_one(1)) {
                break;
            }
        }
    }
}

struct Sink {
    queue: Mutex<Queue>,
    wake: Mutex<Option<AgentWake>>,
}
impl Sink {
    fn reserve(&self, count: usize) -> bool {
        let mut queue = self.queue.lock_or_recover();
        queue.evict_for_reserve(count);
        let budget = queue.reserved.saturating_add(count).saturating_mul(4096);
        if queue.events.len() + queue.reserved + count > EVENT_CAPACITY
            || queue.non_reserved_bytes().saturating_add(budget) > EVENT_BYTES
        {
            return false;
        }
        queue.reserved += count;
        true
    }
    fn release(&self, count: usize) {
        let mut queue = self.queue.lock_or_recover();
        queue.reserved = queue.reserved.saturating_sub(count);
    }
    fn push(&self, envelope: AgentEnvelope, reserve: bool) -> bool {
        // Zero-allocation capped estimate includes raw protocol evidence. This
        // work stays on the producer worker, never a render path.
        let size = estimate_event_bytes(&envelope.kind);
        let mut should_wake = false;
        {
            let mut queue = self.queue.lock_or_recover();
            if reserve {
                queue.reserved = queue.reserved.saturating_sub(1);
                let budget = queue.reserved.saturating_mul(4096);
                queue.evict_for_push(1, size, budget);
                queue.bytes = queue.bytes.saturating_add(size);
                queue.events.push_back(QueuedEvent {
                    envelope,
                    bytes: size,
                    reserved: true,
                });
                should_wake = true;
            } else {
                let budget = queue.reserved.saturating_mul(4096);
                queue.evict_for_push(1, size, budget);
                let fits = queue.events.len() + queue.reserved < EVENT_CAPACITY
                    && queue
                        .bytes
                        .saturating_add(size)
                        .saturating_add(budget)
                        <= EVENT_BYTES;
                if fits || event_eviction_tier(&envelope.kind).is_none() {
                    queue.bytes = queue.bytes.saturating_add(size);
                    queue.events.push_back(QueuedEvent {
                        envelope,
                        bytes: size,
                        reserved: false,
                    });
                    should_wake = true;
                }
            }
        }
        if should_wake {
            let wake = self.wake.lock_or_recover().clone();
            if let Some(wake) = wake {
                wake();
            }
        }
        true
    }
}
enum EmitTarget {
    Buffered {
        events: Vec<(AgentEnvelope, bool)>,
        reserved: usize,
    },
    Live {
        sink: Arc<Sink>,
        generation: Generation,
    },
}

#[derive(Clone)]
struct Emitter {
    target: Arc<Mutex<EmitTarget>>,
    session: SessionId,
    generation: Arc<AtomicU64>,
    producer: ObservationProducer,
}
impl Emitter {
    fn live(
        sink: Arc<Sink>,
        session: SessionId,
        generation: Generation,
        producer: ObservationProducer,
    ) -> Self {
        Self {
            target: Arc::new(Mutex::new(EmitTarget::Live { sink, generation })),
            session,
            generation: Arc::new(AtomicU64::new(generation)),
            producer,
        }
    }

    #[cfg(unix)]
    fn buffered(session: SessionId, producer: ObservationProducer) -> Self {
        Self {
            target: Arc::new(Mutex::new(EmitTarget::Buffered {
                events: Vec::new(),
                reserved: 0,
            })),
            session,
            generation: Arc::new(AtomicU64::new(0)),
            producer,
        }
    }

    fn generation(&self) -> Generation {
        self.generation.load(Ordering::Acquire)
    }

    fn reserve(&self, count: usize) -> bool {
        let live = {
            let mut target = self.target.lock_or_recover();
            match &mut *target {
                EmitTarget::Live { sink, .. } => Some(Arc::clone(sink)),
                EmitTarget::Buffered { events, reserved } => {
                    evict_buffered(events, *reserved, count);
                    if events.len() + *reserved + count > EVENT_CAPACITY {
                        return false;
                    }
                    *reserved += count;
                    return true;
                }
            }
        };
        live.is_some_and(|sink| sink.reserve(count))
    }

    fn release(&self, count: usize) {
        let live = {
            let mut target = self.target.lock_or_recover();
            match &mut *target {
                EmitTarget::Live { sink, .. } => Some(Arc::clone(sink)),
                EmitTarget::Buffered { reserved, .. } => {
                    *reserved = reserved.saturating_sub(count);
                    None
                }
            }
        };
        if let Some(sink) = live {
            sink.release(count);
        }
    }

    #[cfg(unix)]
    fn install(&self, sink: Arc<Sink>, generation: Generation) -> Result<(), AgentStartError> {
        let buffered = {
            let mut target = self.target.lock_or_recover();
            let EmitTarget::Buffered { events, reserved } = &mut *target else {
                return Ok(());
            };
            let reserved_events = events.iter().filter(|(_, reserve)| *reserve).count();
            let total_reserve = reserved.saturating_add(reserved_events);
            if total_reserve > 0 && !sink.reserve(total_reserve) {
                return Err(AgentStartError::Capacity {
                    capacity: EVENT_CAPACITY,
                });
            }
            self.generation.store(generation, Ordering::Release);
            let previous = std::mem::replace(
                &mut *target,
                EmitTarget::Live {
                    sink: Arc::clone(&sink),
                    generation,
                },
            );
            match previous {
                EmitTarget::Buffered { events, .. } => events,
                EmitTarget::Live { .. } => Vec::new(),
            }
        };
        for (mut envelope, reserve) in buffered {
            envelope.generation = generation;
            let _ = sink.push(envelope, reserve);
        }
        Ok(())
    }

    fn event(&self, kind: AgentEvent) -> bool {
        self.emit(kind, false)
    }
    fn emit(&self, kind: AgentEvent, reserve: bool) -> bool {
        let live = {
            let mut target = self.target.lock_or_recover();
            match &mut *target {
                EmitTarget::Live { sink, generation } => Some((Arc::clone(sink), *generation)),
                EmitTarget::Buffered { events, reserved } => {
                    if reserve {
                        *reserved = reserved.saturating_sub(1);
                    }
                    evict_buffered(events, *reserved, 1);
                    if reserve
                        || events.len() + *reserved < EVENT_CAPACITY
                        || event_eviction_tier(&kind).is_none()
                    {
                        events.push((
                            AgentEnvelope {
                                session_id: self.session.clone(),
                                generation: 0,
                                observation: self.producer.observe(ObservationOrigin::Output),
                                kind,
                            },
                            reserve,
                        ));
                    }
                    return true;
                }
            }
        };
        let Some((sink, generation)) = live else {
            return false;
        };
        sink.push(
            AgentEnvelope {
                session_id: self.session.clone(),
                generation,
                observation: self.producer.observe(ObservationOrigin::Output),
                kind,
            },
            reserve,
        )
    }
}
struct CatalogRequest {
    method: &'static str,
    params: Value,
    reply: mpsc::SyncSender<Result<Value, String>>,
}
struct Command {
    completion: Completion,
    intent: SessionIntent,
}
/// Each admitted intent reserves one terminal slot until success/refusal has
/// actually been enqueued. Dropping work cannot silently drop its receipt.
struct Completion {
    emitter: Emitter,
    receipt: Receipt,
    operation: SessionOperation,
    finished: bool,
}
impl Completion {
    fn finish(mut self, result: Result<ResponsePayload, String>) {
        let (success, payload, error) = match result {
            Ok(payload) => (true, payload, None),
            Err(error) => (false, ResponsePayload::Other, Some(error)),
        };
        self.emitter.emit(
            AgentEvent::Response(Box::new(AgentResponse {
                id: Some(self.receipt.0.clone()),
                command: Some(self.operation.clone()),
                success,
                error,
                payload,
                selection_metadata: None,
                output: None,
            })),
            true,
        );
        self.finished = true;
    }
}
impl Drop for Completion {
    fn drop(&mut self) {
        if !self.finished {
            self.emitter.emit(AgentEvent::Response(Box::new(AgentResponse {
                id: Some(self.receipt.0.clone()), command: Some(self.operation.clone()), success: false,
                error: Some("Codex disconnected before the request completed; delivery may be uncertain".into()),
                payload: ResponsePayload::UnknownOutcome, selection_metadata: None, output: None,
            })), true);
        }
    }
}
#[derive(Default)]
struct Physical {
    report: Mutex<Option<(bool, Option<i32>)>>,
    finished: Condvar,
    stop: Mutex<Option<Instant>>,
    running: AtomicBool,
    admission: Mutex<bool>,
    approvals: Mutex<HashSet<String>>,
}
impl Physical {
    fn finish(&self, forced: bool, code: Option<i32>) {
        self.running.store(false, Ordering::Release);
        *self.report.lock_or_recover() = Some((forced, code));
        self.finished.notify_all();
    }
}
#[cfg(unix)]
pub(super) fn standalone_runtime() -> &'static tokio::runtime::Handle {
    static RUNTIME: OnceLock<tokio::runtime::Runtime> = OnceLock::new();
    RUNTIME
        .get_or_init(|| {
            tokio::runtime::Builder::new_multi_thread()
                .worker_threads(1)
                .thread_name("morino-codex-tasks")
                .enable_all()
                .build()
                .expect("morino-codex Tokio runtime must start")
        })
        .handle()
}

pub(super) struct AsyncTaskHandle {
    pub(super) handle: JoinHandle<()>,
    pub(super) done: Arc<(Mutex<bool>, Condvar)>,
}

impl AsyncTaskHandle {
    fn is_finished(&self) -> bool {
        *self.done.0.lock_or_recover() || self.handle.is_finished()
    }

    fn join(self) {
        let guard = self.done.0.lock_or_recover();
        drop(
            self.done
                .1
                .wait_while(guard, |done| !*done && !self.handle.is_finished())
                .unwrap_or_else(|p| p.into_inner()),
        );
    }
}

enum SubagentCommand {
    Refresh {
        completion: Completion,
    },
    Inspect {
        request: ObservationInspectRequest,
        completion: Completion,
    },
    Unsubscribe {
        request_id: String,
    },
}

struct Handle {
    generation: Generation,
    native: Option<NativeSessionIdentity>,
    catalog_requests: mpsc::SyncSender<CatalogRequest>,
    subagent_commands: mpsc::SyncSender<SubagentCommand>,
    commands: mpsc::SyncSender<Command>,
    replies: mpsc::SyncSender<ExtensionReply>,
    physical: Arc<Physical>,
    emitter: Emitter,
    thread: Option<AsyncTaskHandle>,
    #[cfg(unix)]
    wake: Arc<tokio::sync::Notify>,
}

#[cfg(unix)]
struct PreparedCodex {
    session: SessionId,
    handle: Option<Handle>,
    native: NativeSessionIdentity,
}

#[cfg(unix)]
impl Drop for PreparedCodex {
    fn drop(&mut self) {
        if let Some(mut handle) = self.handle.take() {
            let _ = handle.stop(Duration::from_millis(300));
        }
    }
}
impl Handle {
    fn signal(&mut self) {
        #[cfg(unix)]
        self.wake.notify_one();
    }
    fn stop(&mut self, timeout: Duration) -> Option<(bool, Option<i32>)> {
        let deadline = Instant::now() + timeout;
        {
            let mut admission = self.physical.admission.lock_or_recover();
            *admission = false;
            let mut stop = self.physical.stop.lock_or_recover();
            *stop = Some(stop.map_or(deadline, |old| old.min(deadline)));
        }
        self.signal();
        let report = self.physical.report.lock_or_recover();
        let (report, _) = self
            .physical
            .finished
            .wait_timeout_while(report, timeout, |report| report.is_none())
            .unwrap();
        let outcome = *report;
        drop(report);
        if outcome.is_some()
            && let Some(thread) = self.thread.take()
        {
            thread.join();
        }
        outcome
    }
}

/// Native Codex host. Construction/identity reads perform no subprocess work.
pub struct CodexHost {
    permission_consumer: Option<PermissionConsumer>,
    config: CodexConfig,
    runtime: Option<tokio::runtime::Handle>,
    handles: HashMap<SessionId, Handle>,
    generations: HashMap<SessionId, Generation>,
    started_sessions: HashSet<SessionId>,
    sink: Arc<Sink>,
    identities: HashMap<SessionId, LogContext>,
    receipt: u64,
}
impl CodexHost {
    /// Check the same payload bounds before immediate or queued admission.
    pub fn validate_prompt(intent: &SessionIntent) -> Result<(), AgentCommandError> {
        if matches!(intent, SessionIntent::Prompt { text, .. } if text.len() > MAX_PROMPT_BYTES) {
            return Err(AgentCommandError::Rejected {
                code: Some("input_too_large".into()),
                message: "Codex prompt exceeds the 64 KiB input bound".into(),
            });
        }
        if let SessionIntent::Prompt { images, .. } = intent
            && (images.len() > 8
                || images.iter().any(|image| {
                    !matches!(
                        image.mime_type.as_str(),
                        "image/png" | "image/jpeg" | "image/webp" | "image/gif"
                    ) || image.data.len() > 2 * 1024 * 1024
                })
                || images.iter().map(|image| image.data.len()).sum::<usize>() > 3 * 1024 * 1024)
        {
            return Err(AgentCommandError::Rejected {
                code: Some("invalid_images".into()),
                message: "Codex images exceed supported MIME/count/byte bounds".into(),
            });
        }
        Ok(())
    }

    pub fn new(config: CodexConfig) -> Self {
        Self {
            permission_consumer: None,
            config,
            runtime: None,
            handles: HashMap::new(),
            generations: HashMap::new(),
            started_sessions: HashSet::new(),
            sink: Arc::new(Sink {
                queue: Default::default(),
                wake: Mutex::new(None),
            }),
            identities: HashMap::new(),
            receipt: 0,
        }
    }

    /// Share the caller's Tokio runtime for Codex session tasks.
    pub fn with_runtime(mut self, runtime: tokio::runtime::Handle) -> Self {
        self.runtime = Some(runtime);
        self
    }

    #[cfg(unix)]
    fn task_runtime(&self) -> &tokio::runtime::Handle {
        self.runtime
            .as_ref()
            .unwrap_or_else(|| standalone_runtime())
    }

    #[cfg(unix)]
    fn start_catalog(&mut self, request: AgentLaunchRequest) -> Result<PathBuf, String> {
        let session = request.session.clone();
        let emitter = Emitter::live(self.sink.clone(), session.clone(), 1, Default::default());
        let (handle, startup) = worker::spawn(
            &self.config,
            request,
            emitter,
            self.task_runtime(),
            self.permission_consumer.clone(),
        )
        .map_err(|error| error.to_string())?;
        self.handles.insert(session.clone(), handle);
        match startup.recv_timeout(self.config.startup_timeout) {
            Ok(Ok(ready)) => Ok(ready.home),
            result => {
                let _ = self.stop(&session, Duration::from_secs(1));
                Err(match result {
                    Ok(Err(error)) => error.to_string(),
                    _ => "Codex catalog initialization timed out".into(),
                })
            }
        }
    }
    #[cfg(not(unix))]
    fn start_catalog(&mut self, _: AgentLaunchRequest) -> Result<PathBuf, String> {
        Err("Codex catalog requires Unix".into())
    }
    fn reap(&mut self, session: &SessionId) {
        if self
            .handles
            .get(session)
            .is_some_and(|h| h.thread.as_ref().is_some_and(AsyncTaskHandle::is_finished))
            && let Some(mut old) = self.handles.remove(session)
            && let Some(thread) = old.thread.take()
        {
            thread.join();
        }
    }
}
impl AgentRuntimeHost for CodexHost {
    fn set_permission_consumer(&mut self, consumer: PermissionConsumer) {
        self.permission_consumer = Some(consumer);
    }
    fn bind_session_identity(&mut self, session: &SessionId, context: LogContext) {
        self.identities.insert(session.clone(), context);
    }
    fn set_event_ready_wake(&mut self, wake: Option<AgentWake>) {
        *self.sink.wake.lock_or_recover() = wake;
    }
    fn has_pending_exit(&self, session: &SessionId, generation: u64) -> bool {
        self.handles.get(session).is_some_and(|handle| {
            handle.generation == generation
                && (!handle.physical.running.load(Ordering::Acquire)
                    || handle.physical.stop.lock_or_recover().is_some())
        }) || self
            .sink
            .queue
            .lock_or_recover()
            .events
            .iter()
            .any(|entry| {
                entry.envelope.session_id == *session
                    && entry.envelope.generation == generation
                    && matches!(entry.envelope.kind, AgentEvent::Exited { .. })
            })
    }
    fn has_pending_cleanup(&self) -> bool {
        !self.sink.queue.lock_or_recover().events.is_empty()
            || self.handles.values().any(|handle| {
                !*handle.physical.admission.lock_or_recover()
                    || !handle.physical.running.load(Ordering::Acquire)
                    || handle.physical.stop.lock_or_recover().is_some()
            })
    }
    fn status(&self, session: &SessionId) -> AgentStatus {
        match self.handles.get(session) {
            Some(handle) if handle.physical.running.load(Ordering::Acquire) => {
                if handle.physical.stop.lock_or_recover().is_some() {
                    AgentStatus::Stopping {
                        generation: handle.generation,
                    }
                } else {
                    AgentStatus::Running {
                        generation: handle.generation,
                    }
                }
            }
            _ => AgentStatus::NotRunning,
        }
    }
    fn start(&mut self, request: AgentLaunchRequest) -> Result<AgentStartResult, AgentStartError> {
        for id in self.handles.keys().cloned().collect::<Vec<_>>() {
            self.reap(&id);
        }
        if let Some(handle) = self.handles.get(&request.session) {
            if handle.physical.running.load(Ordering::Acquire)
                && handle.physical.stop.lock_or_recover().is_none()
                && let Some(native) = &handle.native
            {
                return Ok(AgentStartResult::new(handle.generation, native.clone()));
            }
            return Err(AgentStartError::Stopping {
                session_id: request.session,
                generation: handle.generation,
            });
        }
        if self.started_sessions.contains(&request.session) && request.resume.is_none() {
            return Err(AgentStartError::InvalidResume {
                detail: "Codex context already exists; an explicit native locator is required"
                    .into(),
            });
        }
        if self.handles.len() >= 16 {
            return Err(AgentStartError::Capacity { capacity: 16 });
        }
        if request
            .selection
            .model
            .as_ref()
            .is_some_and(|m| m.provider != "codex")
        {
            return Err(AgentStartError::Unavailable {
                reason: "Unsupported Codex startup selection".into(),
                hint: None,
            });
        }
        let session = request.session.clone();
        let generation = self
            .generations
            .get(&session)
            .copied()
            .unwrap_or(0)
            .checked_add(1)
            .ok_or_else(|| AgentStartError::Unavailable {
                reason: "Codex generation exhausted".into(),
                hint: None,
            })?;
        self.generations.insert(session.clone(), generation);
        let producer = self
            .identities
            .remove(&session)
            .map(|context| ObservationProducer::default().with_session_identity(&context))
            .unwrap_or_default();
        let emitter = Emitter::live(self.sink.clone(), session.clone(), generation, producer);
        #[cfg(not(unix))]
        {
            let _ = (emitter, request);
            Err(AgentStartError::Unavailable {
                reason: "Codex stdio adapter requires Unix in this implementation".into(),
                hint: None,
            })
        }
        #[cfg(unix)]
        {
            let (handle, startup) = worker::spawn(
                &self.config,
                request,
                emitter,
                self.task_runtime(),
                self.permission_consumer.clone(),
            )?;
            // Retain physical ownership before waiting for initialization. A
            // failed start with unfinished cleanup still blocks replacement.
            self.handles.insert(
                session.clone(),
                Handle {
                    generation,
                    ..handle
                },
            );
            let initialized = match startup.recv_timeout(self.config.startup_timeout) {
                Ok(result) => result,
                Err(_) => Err(AgentStartError::Transport {
                    detail: "Codex initialization timed out".into(),
                    phase: "handshake",
                    reason: "timeout",
                }),
            };
            match initialized {
                Ok(ready) => {
                    let native = ready.native.ok_or_else(|| AgentStartError::InvalidResume {
                        detail: "Codex omitted native session identity".into(),
                    })?;
                    self.handles
                        .get_mut(&session)
                        .expect("owned startup")
                        .native = Some(native.clone());
                    self.started_sessions.insert(session);
                    Ok(AgentStartResult::new(generation, native))
                }
                Err(error) => {
                    let terminal = self
                        .handles
                        .get_mut(&session)
                        .expect("owned startup")
                        .stop(Duration::from_millis(300))
                        .is_some();
                    if terminal {
                        self.handles.remove(&session);
                    }
                    Err(error)
                }
            }
        }
    }
    #[cfg(unix)]
    fn prepare_start(
        &self,
        request: &AgentLaunchRequest,
        preparation: StartPreparation,
    ) -> Option<Result<Box<dyn Any + Send>, AgentStartError>> {
        if request
            .selection
            .model
            .as_ref()
            .is_some_and(|m| m.provider != "codex")
        {
            return Some(Err(AgentStartError::Unavailable {
                reason: "Unsupported Codex startup selection".into(),
                hint: None,
            }));
        }
        let session = request.session.clone();
        let producer = preparation
            .identity
            .as_ref()
            .or_else(|| self.identities.get(&session))
            .map(|context| ObservationProducer::default().with_session_identity(context))
            .unwrap_or_default();
        let emitter = Emitter::buffered(session.clone(), producer);
        let (mut handle, startup) = match worker::spawn(
            &self.config,
            request.clone(),
            emitter,
            self.task_runtime(),
            self.permission_consumer.clone(),
        ) {
            Ok(pair) => pair,
            Err(error) => return Some(Err(error)),
        };
        let initialized = match startup.recv_timeout(self.config.startup_timeout) {
            Ok(result) => result,
            Err(_) => Err(AgentStartError::Transport {
                detail: "Codex initialization timed out".into(),
                phase: "handshake",
                reason: "timeout",
            }),
        };
        match initialized {
            Ok(ready) => match ready.native {
                Some(native) => Some(Ok(Box::new(PreparedCodex {
                    session,
                    handle: Some(handle),
                    native,
                }) as Box<dyn Any + Send>)),
                None => {
                    let _ = handle.stop(Duration::from_millis(300));
                    Some(Err(AgentStartError::InvalidResume {
                        detail: "Codex omitted native session identity".into(),
                    }))
                }
            },
            Err(error) => {
                let _ = handle.stop(Duration::from_millis(300));
                Some(Err(error))
            }
        }
    }
    #[cfg(unix)]
    fn install_start(
        &mut self,
        request: AgentLaunchRequest,
        prepared: PreparedStart,
    ) -> Result<AgentStartResult, AgentStartError> {
        let mut prepared = prepared
            .into_payload()
            .downcast::<PreparedCodex>()
            .map_err(|_| AgentStartError::InvalidResume {
                detail: "Prepared Codex start belongs to another adapter".into(),
            })?;
        if prepared.session != request.session {
            return Err(AgentStartError::InvalidResume {
                detail: "Prepared Codex connection belongs to another session".into(),
            });
        }
        for id in self.handles.keys().cloned().collect::<Vec<_>>() {
            self.reap(&id);
        }
        if let Some(handle) = self.handles.get(&request.session) {
            if handle.physical.running.load(Ordering::Acquire)
                && handle.physical.stop.lock_or_recover().is_none()
                && let Some(native) = &handle.native
            {
                return Ok(AgentStartResult::new(handle.generation, native.clone()));
            }
            return Err(AgentStartError::Stopping {
                session_id: request.session,
                generation: handle.generation,
            });
        }
        if self.started_sessions.contains(&request.session) && request.resume.is_none() {
            return Err(AgentStartError::InvalidResume {
                detail: "Codex context already exists; an explicit native locator is required"
                    .into(),
            });
        }
        if self.handles.len() >= 16 {
            return Err(AgentStartError::Capacity { capacity: 16 });
        }
        let session = request.session;
        let generation = self
            .generations
            .get(&session)
            .copied()
            .unwrap_or(0)
            .checked_add(1)
            .ok_or_else(|| AgentStartError::Unavailable {
                reason: "Codex generation exhausted".into(),
                hint: None,
            })?;
        let mut handle = prepared
            .handle
            .take()
            .ok_or_else(|| AgentStartError::Unavailable {
                reason: "Prepared Codex connection was already consumed".into(),
                hint: None,
            })?;
        if let Err(error) = handle.emitter.install(self.sink.clone(), generation) {
            let _ = handle.stop(Duration::from_millis(300));
            return Err(error);
        }
        self.generations.insert(session.clone(), generation);
        self.identities.remove(&session);
        let native = prepared.native.clone();
        handle.generation = generation;
        handle.native = Some(native.clone());
        self.handles.insert(session.clone(), handle);
        self.started_sessions.insert(session);
        Ok(AgentStartResult::new(generation, native))
    }
    fn send(
        &mut self,
        session: &SessionId,
        intent: SessionIntent,
    ) -> Result<Receipt, AgentCommandError> {
        match self.status(session) {
            AgentStatus::NotRunning => {
                return Err(AgentCommandError::NotRunning {
                    session_id: session.clone(),
                });
            }
            AgentStatus::Stopping { .. } => {
                return Err(AgentCommandError::Stopping {
                    session_id: session.clone(),
                });
            }
            _ => {}
        }
        intent.validate_command_target(crate::capabilities())?;
        if let Some(capability) = intent.required_capability()
            && !crate::capabilities().supports(capability)
        {
            return Err(AgentCommandError::Unsupported { capability });
        }
        Self::validate_prompt(&intent)?;
        self.receipt = self
            .receipt
            .checked_add(1)
            .ok_or(AgentCommandError::InvalidCommand)?;
        let receipt = Receipt::new(format!("codex:{}", self.receipt));
        if !self.sink.reserve(1) {
            return Err(AgentCommandError::Backpressure {
                session_id: session.clone(),
                capacity: EVENT_CAPACITY,
            });
        }
        let handle = self
            .handles
            .get_mut(session)
            .expect("checked running handle");
        let admission = handle.physical.admission.lock_or_recover();
        if !*admission {
            self.sink.release(1);
            return Err(AgentCommandError::Disconnected {
                session_id: session.clone(),
            });
        }
        let completion = Completion {
            emitter: handle.emitter.clone(),
            receipt: receipt.clone(),
            operation: intent.operation(),
            finished: false,
        };
        if let Err(error) = handle.commands.try_send(Command { completion, intent }) {
            let (mut command, full) = match error {
                mpsc::TrySendError::Full(command) => (command, true),
                mpsc::TrySendError::Disconnected(command) => (command, false),
            };
            // This call did not admit the intent, so no completion is owed.
            command.completion.finished = true;
            self.sink.release(1);
            return Err(if full {
                AgentCommandError::Backpressure {
                    session_id: session.clone(),
                    capacity: COMMAND_CAPACITY,
                }
            } else {
                AgentCommandError::Disconnected {
                    session_id: session.clone(),
                }
            });
        }
        drop(admission);
        handle.signal();
        Ok(receipt)
    }
    fn extension_response_typed(
        &mut self,
        session: &SessionId,
        reply: ExtensionReply,
    ) -> Result<(), AgentCommandError> {
        let handle =
            self.handles
                .get_mut(session)
                .ok_or_else(|| AgentCommandError::NotRunning {
                    session_id: session.clone(),
                })?;
        let admission = handle.physical.admission.lock_or_recover();
        if !*admission {
            return Err(AgentCommandError::Stopping {
                session_id: session.clone(),
            });
        }
        if reply.id.len() > 128
            || !matches!(
                reply.answer,
                ExtensionAnswer::Confirmed(_) | ExtensionAnswer::Cancelled
            )
        {
            return Err(AgentCommandError::InvalidCommand);
        }
        let approvals = handle.physical.approvals.lock_or_recover();
        if !approvals.contains(reply.id.as_str()) {
            return Err(AgentCommandError::InvalidCommand);
        }
        handle
            .replies
            .try_send(reply)
            .map_err(|error| match error {
                mpsc::TrySendError::Full(_) => AgentCommandError::Backpressure {
                    session_id: session.clone(),
                    capacity: 16,
                },
                mpsc::TrySendError::Disconnected(_) => AgentCommandError::Disconnected {
                    session_id: session.clone(),
                },
            })?;
        drop(approvals);
        drop(admission);
        handle.signal();
        Ok(())
    }
    fn stop(&mut self, session: &SessionId, timeout: Duration) -> AgentStopOutcome {
        let Some(handle) = self.handles.get_mut(session) else {
            return AgentStopOutcome::NotRunning {
                session_id: session.clone(),
            };
        };
        let generation = handle.generation;
        match handle.stop(timeout) {
            Some((forced, code)) => {
                self.handles.remove(session);
                if forced {
                    AgentStopOutcome::Forced {
                        session_id: session.clone(),
                        generation,
                        code,
                    }
                } else {
                    AgentStopOutcome::Stopped {
                        session_id: session.clone(),
                        generation,
                        code,
                    }
                }
            }
            None => AgentStopOutcome::TimedOut {
                session_id: session.clone(),
                generation,
            },
        }
    }
    fn take_history_response(
        &mut self,
        session: &SessionId,
        generation: u64,
        request: &str,
    ) -> Option<AgentEnvelope> {
        let handle = self.handles.get(session)?;
        if handle.generation != generation {
            return None;
        }
        let mut queue = self.sink.queue.try_lock().ok()?;
        let index = queue
            .events
            .iter()
            .position(|entry| entry.envelope.session_id == *session)?;
        if !queue.events[index]
            .envelope
            .is_history_response(session, generation, request)
        {
            return None;
        }
        let removed = queue.events.remove(index)?;
        queue.bytes = queue.bytes.saturating_sub(removed.bytes);
        Some(removed.envelope)
    }

    fn subagents(&mut self) -> Option<&mut dyn SubagentObserver> {
        Some(self)
    }

    fn poll(&mut self) -> Vec<AgentEnvelope> {
        let mut queue = self.sink.queue.lock_or_recover();
        let events = queue.events.drain(..).map(|entry| entry.envelope).collect();
        queue.bytes = 0;
        events
    }
}

impl SubagentObserver for CodexHost {
    fn validate(
        &mut self,
        session: &SessionId,
        action: &SubagentAction,
    ) -> Result<(), AgentCommandError> {
        let handle = self
            .handles
            .get(session)
            .filter(|handle| {
                handle.physical.running.load(Ordering::Acquire)
                    && handle.physical.stop.lock_or_recover().is_none()
            })
            .ok_or_else(|| AgentCommandError::NotRunning {
                session_id: session.clone(),
            })?;
        match action {
            SubagentAction::Refresh => Ok(()),
            SubagentAction::Inspect(SubagentInspectionRequest::Observation(request)) => {
                if request.limit == 0 || request.limit > crate::subagents::MAX_MESSAGES {
                    return Err(AgentCommandError::InvalidCommand);
                }
                let Some(native) = &handle.native else {
                    return Err(AgentCommandError::NotRunning {
                        session_id: session.clone(),
                    });
                };
                if request.target.identity.owner_session_uuid != native.session_id.0
                    || request.target.identity.provider_id != crate::KEY
                    || request.target.epoch
                        != crate::subagents::epoch(&native.session_id.0, handle.generation)
                {
                    return Err(AgentCommandError::InvalidCommand);
                }
                Ok(())
            }
            SubagentAction::Steer(_) => Err(AgentCommandError::Unsupported {
                capability: Capability::SubagentControl,
            }),
        }
    }

    fn discover(&mut self, session: &SessionId) -> Result<Receipt, AgentCommandError> {
        self.send(session, SessionIntent::DiscoverCommands)
    }

    fn refresh(&mut self, session: &SessionId) -> Result<Receipt, AgentCommandError> {
        self.validate(session, &SubagentAction::Refresh)?;
        self.receipt = self
            .receipt
            .checked_add(1)
            .ok_or(AgentCommandError::InvalidCommand)?;
        let receipt = Receipt::new(format!("codex:{}", self.receipt));
        if !self.sink.reserve(1) {
            return Err(AgentCommandError::Backpressure {
                session_id: session.clone(),
                capacity: EVENT_CAPACITY,
            });
        }
        let handle = self
            .handles
            .get_mut(session)
            .expect("validated running handle");
        let admission = handle.physical.admission.lock_or_recover();
        if !*admission {
            self.sink.release(1);
            return Err(AgentCommandError::Disconnected {
                session_id: session.clone(),
            });
        }
        let completion = Completion {
            emitter: handle.emitter.clone(),
            receipt: receipt.clone(),
            operation: SessionOperation::Other("subagent_refresh".into()),
            finished: false,
        };
        if let Err(error) = handle
            .subagent_commands
            .try_send(SubagentCommand::Refresh { completion })
        {
            let (cmd, full) = match error {
                mpsc::TrySendError::Full(cmd) => (cmd, true),
                mpsc::TrySendError::Disconnected(cmd) => (cmd, false),
            };
            let SubagentCommand::Refresh { mut completion } = cmd else {
                unreachable!()
            };
            completion.finished = true;
            self.sink.release(1);
            return Err(if full {
                AgentCommandError::Backpressure {
                    session_id: session.clone(),
                    capacity: 16,
                }
            } else {
                AgentCommandError::Disconnected {
                    session_id: session.clone(),
                }
            });
        }
        drop(admission);
        handle.signal();
        Ok(receipt)
    }

    fn inspect(
        &mut self,
        session: &SessionId,
        request: SubagentInspectionRequest,
    ) -> Result<Receipt, AgentCommandError> {
        self.validate(session, &SubagentAction::Inspect(request.clone()))?;
        let SubagentInspectionRequest::Observation(request) = request;
        self.receipt = self
            .receipt
            .checked_add(1)
            .ok_or(AgentCommandError::InvalidCommand)?;
        let receipt = Receipt::new(format!("codex:{}", self.receipt));
        if !self.sink.reserve(1) {
            return Err(AgentCommandError::Backpressure {
                session_id: session.clone(),
                capacity: EVENT_CAPACITY,
            });
        }
        let handle = self
            .handles
            .get_mut(session)
            .expect("validated running handle");
        let admission = handle.physical.admission.lock_or_recover();
        if !*admission {
            self.sink.release(1);
            return Err(AgentCommandError::Disconnected {
                session_id: session.clone(),
            });
        }
        let completion = Completion {
            emitter: handle.emitter.clone(),
            receipt: receipt.clone(),
            operation: SessionOperation::Other("subagent_inspect".into()),
            finished: false,
        };
        if let Err(error) = handle
            .subagent_commands
            .try_send(SubagentCommand::Inspect {
                request,
                completion,
            })
        {
            let (cmd, full) = match error {
                mpsc::TrySendError::Full(cmd) => (cmd, true),
                mpsc::TrySendError::Disconnected(cmd) => (cmd, false),
            };
            let SubagentCommand::Inspect { mut completion, .. } = cmd else {
                unreachable!()
            };
            completion.finished = true;
            self.sink.release(1);
            return Err(if full {
                AgentCommandError::Backpressure {
                    session_id: session.clone(),
                    capacity: 16,
                }
            } else {
                AgentCommandError::Disconnected {
                    session_id: session.clone(),
                }
            });
        }
        drop(admission);
        handle.signal();
        Ok(receipt)
    }

    fn steer(
        &mut self,
        _session: &SessionId,
        _request: ObservationSteerRequest,
    ) -> Result<Receipt, AgentCommandError> {
        Err(AgentCommandError::Unsupported {
            capability: Capability::SubagentControl,
        })
    }

    fn unsubscribe(&mut self, session: &SessionId, request_id: &str) {
        let Some(handle) = self.handles.get_mut(session) else {
            return;
        };
        if handle
            .subagent_commands
            .try_send(SubagentCommand::Unsubscribe {
                request_id: request_id.to_owned(),
            })
            .is_ok()
        {
            handle.signal();
        }
    }
}
impl Drop for CodexHost {
    fn drop(&mut self) {
        for handle in self.handles.values_mut() {
            let _ = handle.stop(Duration::from_millis(250));
        }
    }
}
