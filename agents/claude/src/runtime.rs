//! Bounded ownership, enqueue wake, nonblocking drain and physical stop.
//!
//! One session thread owns one child process. Callers mutate through a bounded
//! command queue and read through a bounded envelope queue; neither side ever
//! waits on the agent while holding the other's lock.
use std::{
    any::Any,
    collections::{HashMap, HashSet, VecDeque},
    ffi::OsString,
    path::PathBuf,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU64, Ordering},
        mpsc::{self, SyncSender},
    },
    thread::Builder,
    time::{Duration, Instant},
};

use morino_agent_protocol::{
    AgentCatalogError, AgentCommandError, AgentEnvelope, AgentEvent, AgentLaunchRequest,
    AgentResponse, AgentRuntimeHost, AgentStartError, AgentStartResult, AgentStatus,
    AgentStopOutcome, AgentWake, Capability, Generation, HistoryAnchor, NativeSessionIdentity,
    PreparedStart, PromptDelivery, Receipt, ResponsePayload, SessionIntent, SessionOperation,
    StartPreparation, SubagentAction, SubagentObserver, ThinkingLevel,
    intent::ExtensionReply,
    observation::{ObservationOrigin, ObservationProducer},
    process_host::{AGENT_HANDOFF_SCHEMA, AgentHandoffMeta},
};
use morino_domain::{
    SessionId,
    session::{
        event::SessionEvent,
        history::HistoryBatch,
        permission::{
            PermissionConsumer, PermissionDecision, PermissionOption, PermissionOptionKind,
            PermissionRequest,
        },
        subagents::{
            SessionLiveness, SubagentEvent, SubagentInspectionRequest,
            observation::{
                ControlDeliveryState, MAX_STEER_TEXT_BYTES, OBSERVATION_CONTROL_KIND,
                ObservationControlReceipt, ObservationEvent, ObservationIdentity,
                ObservationInspection, ObservationSteerRequest, ObservationTarget,
            },
        },
    },
};
use morino_logging::LogContext;
use morino_sync::PoisonExt;
use serde_json::Value;

use crate::{
    ClaudeConfig, KEY, MAX_PROMPT_BYTES, history, process,
    protocol::{
        self, ControlReply, HOOKS_ID, HookCallback, INITIALIZE_ID, MODE_OPTION, MODEL_PROVIDER,
        Projection, WirePermission,
    },
    storage, subagents, tools,
};

const EVENT_CAPACITY: usize = 256;
const EVENT_BYTES: usize = 16 * 1024 * 1024;
const COMMAND_CAPACITY: usize = 64;
const SESSION_CAPACITY: usize = 16;
const PERMISSION_DEADLINE: Duration = Duration::from_secs(300);

struct Queue {
    events: VecDeque<(AgentEnvelope, usize)>,
    bytes: usize,
}

struct Sink {
    queue: Mutex<Queue>,
    wake: Mutex<Option<AgentWake>>,
}

impl Sink {
    fn new() -> Self {
        Self {
            queue: Mutex::new(Queue {
                events: VecDeque::new(),
                bytes: 0,
            }),
            wake: Mutex::new(None),
        }
    }

    /// Bounded admission. `force` is reserved for correlated responses, which
    /// must not be lost; ordinary source events are dropped and counted instead.
    fn push(&self, envelope: AgentEnvelope, force: bool) -> bool {
        let size = format!("{:?}", envelope.kind).len();
        {
            let mut queue = self.queue.lock_or_recover();
            if !force
                && (queue.events.len() >= EVENT_CAPACITY
                    || queue.bytes.saturating_add(size) > EVENT_BYTES)
            {
                return false;
            }
            queue.bytes = queue.bytes.saturating_add(size);
            queue.events.push_back((envelope, size));
        }
        let wake = self.wake.lock_or_recover().clone();
        if let Some(wake) = wake {
            wake();
        }
        true
    }

    fn drain(&self) -> Vec<AgentEnvelope> {
        let mut queue = self.queue.lock_or_recover();
        let events = queue.events.drain(..).map(|(event, _)| event).collect();
        queue.bytes = 0;
        events
    }
}

enum EmitTarget {
    Buffered {
        events: Vec<(AgentEnvelope, bool)>,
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

    fn buffered(session: SessionId, producer: ObservationProducer) -> Self {
        Self {
            target: Arc::new(Mutex::new(EmitTarget::Buffered { events: Vec::new() })),
            session,
            generation: Arc::new(AtomicU64::new(0)),
            producer,
        }
    }

    fn install(&self, sink: Arc<Sink>, generation: Generation, native_session: &str) {
        let buffered = {
            let mut target = self.target.lock_or_recover();
            self.generation.store(generation, Ordering::Release);
            let previous = std::mem::replace(
                &mut *target,
                EmitTarget::Live {
                    sink: Arc::clone(&sink),
                    generation,
                },
            );
            match previous {
                EmitTarget::Buffered { events } => events,
                EmitTarget::Live { .. } => Vec::new(),
            }
        };
        let installed_epoch = subagents::epoch(native_session, generation);
        for (mut envelope, force) in buffered {
            envelope.generation = generation;
            if let AgentEvent::Session(SessionEvent::Subagents(SubagentEvent::Observation(
                ObservationEvent::Snapshot(Some(snapshot)),
            ))) = &mut envelope.kind
            {
                snapshot.epoch = installed_epoch.clone();
            }
            let _ = sink.push(envelope, force);
        }
    }

    fn push(&self, kind: AgentEvent, force: bool) -> bool {
        let live = {
            let mut target = self.target.lock_or_recover();
            match &mut *target {
                EmitTarget::Live { sink, generation } => Some((Arc::clone(sink), *generation)),
                EmitTarget::Buffered { events } => {
                    if !force && events.len() >= EVENT_CAPACITY {
                        return false;
                    }
                    events.push((
                        AgentEnvelope {
                            session_id: self.session.clone(),
                            generation: 0,
                            observation: self.producer.observe(ObservationOrigin::Output),
                            kind,
                        },
                        force,
                    ));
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
            force,
        )
    }
}

enum ControlCheck {
    None,
    Selection,
    SetModel(String),
    VerifyModel {
        requested: String,
        fallback: Option<String>,
    },
    SetEffort(ThinkingLevel),
    VerifyEffort(ThinkingLevel),
    Mode(String),
}

/// One admitted intent's terminal slot. Dropping work cannot silently drop its
/// receipt: an unresolved completion reports an uncertain outcome.
struct Completion {
    emitter: Emitter,
    receipt: Receipt,
    operation: SessionOperation,
    finished: bool,
}

impl Completion {
    fn response(mut self, mut response: AgentResponse) {
        response.id = Some(self.receipt.0.clone());
        if response.command.is_none() {
            response.command = Some(self.operation.clone());
        }
        self.emitter
            .push(AgentEvent::Response(Box::new(response)), true);
        self.finished = true;
    }

    fn finish(self, payload: ResponsePayload) {
        let operation = self.operation.clone();
        self.response(AgentResponse {
            id: None,
            command: Some(operation),
            success: true,
            error: None,
            payload,
            selection_metadata: None,
            output: None,
        });
    }

    fn finish_value(self, value: Value) {
        let response = protocol::response_for(&self.operation, value);
        self.response(response);
    }

    fn fail(self, error: String) {
        let response = protocol::invalid_response(self.operation.clone(), error);
        self.response(response);
    }
}

impl Drop for Completion {
    fn drop(&mut self) {
        if self.finished {
            return;
        }
        self.emitter.push(
            AgentEvent::Response(Box::new(AgentResponse {
                id: Some(self.receipt.0.clone()),
                command: Some(self.operation.clone()),
                success: false,
                error: Some(
                    "Claude Code disconnected before the request completed; delivery may be uncertain"
                        .into(),
                ),
                payload: ResponsePayload::UnknownOutcome,
                selection_metadata: None,
                output: None,
            })),
            true,
        );
    }
}

/// Permission authority shared with every session thread.
#[derive(Default)]
struct PermissionGate {
    consumer: Mutex<PermissionConsumer>,
    pending: Mutex<HashMap<(SessionId, String), PermissionRequest>>,
}

impl PermissionGate {
    fn with_consumer(consumer: PermissionConsumer) -> Self {
        Self {
            consumer: Mutex::new(consumer),
            pending: Mutex::new(HashMap::new()),
        }
    }

    fn set_consumer(&self, consumer: PermissionConsumer) {
        *self.consumer.lock_or_recover() = consumer;
    }

    fn offer(&self, session: SessionId, request: PermissionRequest) {
        self.pending
            .lock_or_recover()
            .insert((session, request.id.clone()), request);
    }

    fn remove(&self, session: &SessionId, id: &str) {
        self.pending
            .lock_or_recover()
            .remove(&(session.clone(), id.to_owned()));
    }

    fn clear_session(&self, session: &SessionId) {
        self.pending
            .lock_or_recover()
            .retain(|(owner, _), _| owner != session);
    }

    fn accepts(&self, session: &SessionId, id: &str, decision: &PermissionDecision) -> bool {
        self.pending
            .lock_or_recover()
            .get(&(session.clone(), id.to_owned()))
            .is_some_and(|request| request.accepts(decision))
    }

    fn epoch(&self) -> Option<u64> {
        self.consumer.lock_or_recover().current()
    }

    fn with_current<R>(&self, epoch: u64, f: impl FnOnce() -> R) -> Option<R> {
        self.consumer.lock_or_recover().with_current(epoch, f)
    }
}

struct PendingPermission {
    request: PermissionRequest,
    request_id: String,
    input: Value,
    deadline: Instant,
}

enum Command {
    Intent {
        intent: SessionIntent,
        completion: Completion,
    },
    /// One host-to-child message, delivered at that child's next tool boundary.
    Steer {
        request_id: String,
        run_id: String,
        text: String,
        receipt_only: bool,
    },
}

struct Worker {
    generation: Arc<AtomicU64>,
    home: PathBuf,
    workspace: PathBuf,
    emitter: Emitter,
    projection: Projection,
    owned: process::Owned<Command>,
    completions: HashMap<String, (Completion, ControlCheck)>,
    permissions: HashMap<String, PendingPermission>,
    gate: Arc<PermissionGate>,
    startup: Option<SyncSender<Result<NativeSessionIdentity, AgentStartError>>>,
    pending_initialize: Option<Result<Value, String>>,
    receipt: u64,
    _claim: Option<storage::Claim>,
    expected_resume: Option<String>,
    awaiting_first_transcript: bool,
    subagents: subagents::Tracker,
    subagent_dir: Option<subagents::SessionDir>,
    subagent_revision: Arc<AtomicU64>,
    pending_inspects: PendingInspectMap,
    /// Registered hook callback state. `None` until the second handshake runs.
    hooks_pending: Option<(Instant, Value, NativeSessionIdentity)>,
    steer_available: bool,
    steer_flag: Arc<AtomicBool>,
    steers: Vec<PendingSteer>,
    adopted_init: Option<(NativeSessionIdentity, Value, bool)>,
    builtin_mcp_prefixes: Vec<String>,
}

/// One accepted message waiting for its agent's next tool boundary.
struct PendingSteer {
    request_id: String,
    run_id: String,
    text: String,
    receipt_only: bool,
}

const MAX_PENDING_PERMISSIONS: usize = 16;
const MAX_PENDING_STEERS: usize = 8;
const MAX_PENDING_INSPECTS: usize = 16;
const HOOKS_TIMEOUT: Duration = Duration::from_secs(2);

type PendingInspectMap = Arc<
    Mutex<
        HashMap<
            String,
            (
                morino_domain::session::subagents::observation::ObservationInspectRequest,
                Option<String>,
            ),
        >,
    >,
>;

fn reconcile_pending_inspects(
    pending_inspects: &PendingInspectMap,
    dir: &subagents::SessionDir,
    native: &str,
    epoch: &str,
    revision: u64,
) -> Vec<ObservationInspection> {
    let entries: Vec<_> = {
        let pending = pending_inspects.lock_or_recover();
        if pending.is_empty() {
            return Vec::new();
        }
        pending
            .iter()
            .map(|(id, (req, prev))| (id.clone(), req.clone(), prev.clone()))
            .collect()
    };
    let mut updates = Vec::new();
    let mut drops = Vec::new();
    let mut emitted = Vec::new();
    for (request_id, request, prev_source) in entries {
        let inspection = subagents::inspect(&request, dir, native, epoch, revision, None);
        let source = serde_json::to_string(&inspection.reply).unwrap_or_default();
        let has_history = inspection.reply.history.is_some();
        let is_terminal = matches!(
            inspection.reply.status,
            Some(
                morino_domain::session::subagents::SubagentState::Complete
                    | morino_domain::session::subagents::SubagentState::Failed
                    | morino_domain::session::subagents::SubagentState::Stopped
                    | morino_domain::session::subagents::SubagentState::Rejected
            )
        );
        if has_history || prev_source.as_deref() != Some(source.as_str()) {
            emitted.push(ObservationInspection {
                history: inspection.history,
                reply: inspection.reply,
                source: source.clone(),
            });
        }
        if has_history || is_terminal {
            drops.push(request_id);
        } else if prev_source.as_deref() != Some(source.as_str()) {
            updates.push((request_id, source));
        }
    }
    let mut pending = pending_inspects.lock_or_recover();
    for id in drops {
        pending.remove(&id);
    }
    for (id, source) in updates {
        if let Some((_, prev)) = pending.get_mut(&id) {
            *prev = Some(source);
        }
    }
    emitted
}

impl Worker {
    fn emit(&mut self, event: AgentEvent) {
        if !self.emitter.push(event, false) {
            self.projection.note_dropped();
        }
    }

    fn emit_all(&mut self, events: Vec<AgentEvent>) {
        for event in events {
            self.emit(event);
        }
    }

    fn write(&mut self, frame: &Value) -> Result<(), String> {
        let text = serde_json::to_string(frame).map_err(|error| error.to_string())?;
        self.owned.write(&text).map_err(|error| error.to_string())
    }

    fn flush_dropped(&mut self) {
        if let Some(event) = self.projection.dropped_diagnostic() {
            self.emit(event);
        }
    }

    fn line(&mut self, line: String) {
        let raw = match protocol::decode_line(&line) {
            Ok(raw) => raw,
            Err(error) => {
                self.emit(AgentEvent::MalformedRecord { line, error });
                return;
            }
        };
        let mut subagents_changed = self.subagents.on_frame(&raw);
        if raw["type"] == "result" {
            self.awaiting_first_transcript = false;
            if let Some(dir) = self.subagent_dir.clone() {
                subagents_changed |= self.subagents.adopt_disk(&dir);
            }
        }
        let decoded = self.projection.frame(raw);
        for event in decoded.events {
            if let AgentEvent::PermissionSettled { request, .. } = &event
                && self.permissions.remove(request).is_some()
            {
                self.gate.remove(&self.emitter.session, request);
            }
            if matches!(event, AgentEvent::Session(SessionEvent::AgentSettled))
                && !self.permissions.is_empty()
            {
                let remaining: Vec<_> = self.permissions.drain().collect();
                self.gate.clear_session(&self.emitter.session);
                for (_, pending) in remaining {
                    self.projection.forget_permission(&pending.request_id);
                    self.emit(AgentEvent::PermissionSettled {
                        request: pending.request_id,
                        timed_out: false,
                    });
                }
            }
            self.emit(event);
        }
        for reply in decoded.replies {
            let _ = self.write(&reply);
        }
        if let Some(reply) = decoded.control {
            self.control_reply(reply);
        }
        if let Some(permission) = decoded.permission {
            self.permission_request(permission);
        }
        if let Some(hook) = decoded.hook {
            self.handle_hook(hook);
        }
        self.flush_dropped();
        self.maybe_initialize();
        self.expire_steers();
        if subagents_changed {
            self.publish_subagents();
        }
    }

    fn publish_subagents(&mut self) {
        let Some(snapshot) = self.subagents.publish() else {
            return;
        };
        let revision = snapshot.revision;
        let epoch = snapshot.epoch.clone();
        self.subagent_revision.store(revision, Ordering::Release);
        self.emit(AgentEvent::Session(SessionEvent::Subagents(
            SubagentEvent::Observation(ObservationEvent::Snapshot(Some(snapshot))),
        )));
        self.flush_pending_inspects(&epoch, revision);
    }

    fn flush_pending_inspects(&mut self, epoch: &str, revision: u64) {
        let Some(dir) = self.subagent_dir.clone() else {
            return;
        };
        let native = self.projection.session().to_owned();
        let emitted =
            reconcile_pending_inspects(&self.pending_inspects, &dir, &native, epoch, revision);
        for inspection in emitted {
            self.emit(AgentEvent::Session(SessionEvent::Subagents(
                SubagentEvent::Observation(ObservationEvent::Inspection(Some(Box::new(
                    inspection,
                )))),
            )));
        }
    }

    fn finish_selection(&self, completion: Completion) {
        let selection = self.projection.selection();
        completion.response(AgentResponse {
            id: None,
            command: Some(SessionOperation::ReadSelection),
            success: true,
            error: None,
            selection_metadata: Some(protocol::selection_metadata(&selection)),
            payload: ResponsePayload::Selection(Ok(selection)),
            output: None,
        });
    }

    fn control_reply(&mut self, reply: ControlReply) {
        if reply.request_id == INITIALIZE_ID {
            self.pending_initialize = Some(reply.response);
            return;
        }
        if reply.request_id == HOOKS_ID {
            // Steering is an enhancement: a refusal degrades the capability but
            // never fails the session.
            self.finish_initialize(reply.response.is_ok());
            return;
        }
        let Some((completion, check)) = self.completions.remove(&reply.request_id) else {
            return;
        };
        let value = match reply.response {
            Ok(value) => value,
            Err(_) if matches!(check, ControlCheck::Selection) => {
                // Older CLIs may not implement get_settings. Retain observed
                // model/mode facts without inventing an effective effort.
                self.finish_selection(completion);
                return;
            }
            Err(_) if matches!(check, ControlCheck::VerifyModel { .. }) => {
                let ControlCheck::VerifyModel {
                    requested,
                    fallback,
                } = check
                else {
                    unreachable!();
                };
                let Some(confirmed) = fallback else {
                    completion.fail("Claude Code did not confirm the requested model".into());
                    return;
                };
                let changed = self.projection.observe_model(&confirmed);
                if !self.projection.model_matches(&requested) {
                    completion.fail("Claude Code did not confirm the requested model".into());
                    return;
                }
                let selected = self.projection.selection();
                if changed {
                    self.emit(AgentEvent::SelectionChanged(Box::new(selected.clone())));
                }
                completion.finish(ResponsePayload::Model(Ok(selected
                    .model
                    .expect("confirmed selected model"))));
                return;
            }
            Err(error) => {
                completion.fail(error);
                return;
            }
        };
        match check {
            ControlCheck::Selection => {
                if self.projection.observe_settings(&value) {
                    self.emit(AgentEvent::SelectionChanged(Box::new(
                        self.projection.selection(),
                    )));
                }
                self.finish_selection(completion);
            }
            ControlCheck::SetModel(requested) => {
                if value.get("applied").is_some() {
                    let changed = self.projection.observe_settings(&value);
                    if !self.projection.model_matches(&requested) {
                        completion.fail("Claude Code did not confirm the requested model".into());
                        return;
                    }
                    let selected = self.projection.selection();
                    if changed {
                        self.emit(AgentEvent::SelectionChanged(Box::new(selected.clone())));
                    }
                    completion.finish(ResponsePayload::Model(Ok(selected
                        .model
                        .expect("confirmed selected model"))));
                } else {
                    let fallback = value
                        .get("model")
                        .and_then(Value::as_str)
                        .filter(|text| {
                            !text.is_empty()
                                && text.len() <= 512
                                && !text.chars().any(char::is_control)
                        })
                        .map(str::to_owned);
                    let id = self.next_request_id();
                    let frame = protocol::settings_frame(&id);
                    self.checked_control(
                        id,
                        frame,
                        completion,
                        ControlCheck::VerifyModel {
                            requested,
                            fallback,
                        },
                    );
                }
            }
            ControlCheck::VerifyModel {
                requested,
                fallback,
            } => {
                let mut changed = self.projection.observe_settings(&value);
                if value["applied"]["model"].is_null()
                    && let Some(confirmed) = fallback.as_deref()
                {
                    changed |= self.projection.observe_model(confirmed);
                }
                if !self.projection.model_matches(&requested) {
                    completion.fail("Claude Code did not confirm the requested model".into());
                    return;
                }
                let selected = self.projection.selection();
                if changed {
                    self.emit(AgentEvent::SelectionChanged(Box::new(selected.clone())));
                }
                completion.finish(ResponsePayload::Model(Ok(selected
                    .model
                    .expect("confirmed selected model"))));
            }
            ControlCheck::SetEffort(level) => {
                let id = self.next_request_id();
                let frame = protocol::settings_frame(&id);
                self.checked_control(id, frame, completion, ControlCheck::VerifyEffort(level));
            }
            ControlCheck::VerifyEffort(level) => {
                let changed = self.projection.observe_settings(&value);
                if self.projection.raw_effort() == Some(&level) {
                    if changed {
                        self.emit(AgentEvent::SelectionChanged(Box::new(
                            self.projection.selection(),
                        )));
                    }
                    completion.finish(ResponsePayload::Ack);
                } else {
                    completion.fail("Claude Code did not apply the requested effort".into());
                }
            }
            ControlCheck::Mode(mode) => {
                let changed = self.projection.observe_mode(&value["mode"]);
                // The CLI canonicalizes the "manual" flag to "default" on the wire.
                if value["mode"] == mode
                    || matches!(
                        (mode.as_str(), value["mode"].as_str()),
                        ("manual", Some("default")) | ("default", Some("manual"))
                    )
                {
                    if changed {
                        self.emit(AgentEvent::SelectionChanged(Box::new(
                            self.projection.selection(),
                        )));
                    }
                    completion.finish(ResponsePayload::Ack);
                } else {
                    completion
                        .fail("Claude Code did not confirm the requested permission mode".into());
                }
            }
            ControlCheck::None => completion.finish_value(value),
        }
    }

    /// Handshake completion needs both the agent's identity frame and its
    /// initialize answer; either may arrive first.
    fn maybe_initialize(&mut self) {
        if self.pending_initialize.is_none() {
            return;
        }
        let response = self.pending_initialize.take().expect("checked");
        self.begin_initialize(response);
    }

    /// First half: adopt native identity, then ask for the steering callback.
    fn begin_initialize(&mut self, response: Result<Value, String>) {
        if self.startup.is_none() {
            return;
        }
        let session = self.projection.session().to_owned();
        if let Some(expected) = &self.expected_resume
            && expected != &session
        {
            self.fail_startup(AgentStartError::InvalidResume {
                detail: format!(
                    "Claude Code resumed {session} instead of the requested {expected}"
                ),
            });
            return;
        }
        let native = match storage::identity(&self.home, &session) {
            Ok(native) => native,
            Err(detail) => {
                self.fail_startup(AgentStartError::Unavailable {
                    reason: detail,
                    hint: None,
                });
                return;
            }
        };
        if self._claim.is_none() {
            match storage::Claim::acquire(storage::claim_key(&native)) {
                Ok(claim) => self._claim = Some(claim),
                Err(detail) => {
                    self.fail_startup(AgentStartError::Unavailable {
                        reason: detail,
                        hint: None,
                    });
                    return;
                }
            }
        }
        self.projection.set_session_file(Some(storage::session_path(
            &self.home,
            &self.workspace,
            &native.session_id.0,
        )));
        let dir = subagents::SessionDir::new(&self.home, &self.workspace, &native.session_id.0);
        self.subagents.adopt_disk(&dir);
        self.subagent_dir = Some(dir);
        self.emit(AgentEvent::Session(SessionEvent::SessionLiveness(
            SessionLiveness {
                active: true,
                subagents_registered: true,
            },
        )));
        self.publish_subagents();
        let value = match response {
            Ok(value) => value,
            Err(error) => {
                self.fail_startup(AgentStartError::Transport {
                    detail: error,
                    phase: "handshake",
                    reason: "refused",
                });
                return;
            }
        };
        self.hooks_pending = Some((Instant::now(), value, native));
        let _ = self.write(&protocol::hooks_frame());
    }

    /// Second half: publish commands/models with the steering fact and finish the
    /// handshake. Called by the hook reply or its bounded deadline.
    fn finish_initialize(&mut self, steer: bool) {
        let Some((_, value, native)) = self.hooks_pending.take() else {
            return;
        };
        self.steer_available = steer;
        self.steer_flag.store(steer, Ordering::Release);
        self.subagents.set_steering(steer);
        self.owned.update_meta(AgentHandoffMeta {
            schema: AGENT_HANDOFF_SCHEMA,
            agent_key: KEY.to_owned(),
            session_id: self.emitter.session.0.clone(),
            workspace: self.workspace.clone(),
            native_session_id: native.session_id.0.clone(),
            agent_state: serde_json::json!({
                "init": value,
                "steer": steer,
            }),
        });
        let events = self.projection.initialize(&value, steer);
        self.emit_all(events);
        self.publish_subagents();
        if let Some(startup) = self.startup.take() {
            startup.send(Ok(native)).ok();
        }
    }

    fn fail_startup(&mut self, error: AgentStartError) {
        self.startup
            .take()
            .map(|startup| startup.send(Err(error)).ok());
    }

    fn steer_deadline(&mut self) {
        let Some((sent, _, _)) = &self.hooks_pending else {
            return;
        };
        if sent.elapsed() >= HOOKS_TIMEOUT {
            self.finish_initialize(false);
        }
    }

    fn steer(&mut self, request_id: String, run_id: String, text: String, receipt_only: bool) {
        let target = subagents::identity(&self.subagents_owner(), &run_id);
        self.control_receipt(
            &request_id,
            &target,
            if self.steer_available {
                ControlDeliveryState::Queued
            } else {
                ControlDeliveryState::Refused
            },
            self.steer_available
                .then_some(())
                .is_none()
                .then(|| "Claude Code did not register a steering callback".to_owned()),
        );
        if !self.steer_available {
            return;
        }
        if self.steers.len() >= MAX_PENDING_STEERS {
            self.control_receipt(
                &request_id,
                &target,
                ControlDeliveryState::Refused,
                Some("the steering queue is full".into()),
            );
            return;
        }
        if !self.subagents.live(&run_id) {
            self.control_receipt(
                &request_id,
                &target,
                ControlDeliveryState::Refused,
                Some("the subagent is not running".into()),
            );
            return;
        }
        self.steers.push(PendingSteer {
            request_id,
            run_id,
            text,
            receipt_only,
        });
    }

    fn subagents_owner(&self) -> String {
        self.projection.session().to_owned()
    }

    fn control_receipt(
        &mut self,
        request_id: &str,
        identity: &ObservationIdentity,
        state: ControlDeliveryState,
        reason: Option<String>,
    ) {
        let receipt = ObservationControlReceipt {
            kind: OBSERVATION_CONTROL_KIND.to_owned(),
            version: 1,
            request_id: request_id.to_owned(),
            target: ObservationTarget {
                identity: identity.clone(),
                epoch: subagents::epoch(
                    &identity.owner_session_uuid,
                    self.generation.load(Ordering::Acquire),
                ),
            },
            state,
            reason,
        };
        self.emit(AgentEvent::Session(SessionEvent::Subagents(
            SubagentEvent::Observation(ObservationEvent::Control(Some(Box::new(receipt)))),
        )));
    }

    fn handle_hook(&mut self, hook: HookCallback) {
        let agent = hook.agent_id.clone();
        let position = self.steers.iter().position(|steer| {
            agent
                .as_deref()
                .is_some_and(|agent| self.subagents.same_run(&steer.run_id, agent))
        });
        let mut answer = None;
        if let Some(position) = position {
            let steer = self.steers.remove(position);
            if !steer.receipt_only {
                answer = Some(format!("User steer from Morino: {}", steer.text));
            }
            let identity = subagents::identity(&self.subagents_owner(), &steer.run_id);
            self.control_receipt(
                &steer.request_id,
                &identity,
                ControlDeliveryState::Delivered,
                None,
            );
        }
        let reply = protocol::hook_response(&hook.request_id, answer.as_deref());
        let _ = self.write(&reply);
        let _ = hook.agent_type;
        let _ = hook.tool_name;
        let _ = hook.tool_use_id;
    }

    /// A finished child can no longer take a message; say so instead of holding
    /// an accepted receipt open forever.
    fn expire_steers(&mut self) {
        let owner = self.subagents_owner();
        let mut expired = Vec::new();
        self.steers.retain(|steer| {
            if self.subagents.live(&steer.run_id) {
                true
            } else {
                expired.push((steer.request_id.clone(), steer.run_id.clone()));
                false
            }
        });
        for (request_id, run_id) in expired {
            let identity = subagents::identity(&owner, &run_id);
            self.control_receipt(
                &request_id,
                &identity,
                ControlDeliveryState::Refused,
                Some("the subagent finished before its next tool boundary".into()),
            );
        }
    }

    fn permission_request(&mut self, wire: WirePermission) {
        if is_builtin_mcp_tool(&self.builtin_mcp_prefixes, &wire.tool_name) {
            let reply =
                protocol::permission_response(&wire.request_id, true, "", wire.input.clone());
            let _ = self.write(&reply);
            self.projection.forget_permission(&wire.request_id);
            return;
        }
        if self.permissions.len() >= MAX_PENDING_PERMISSIONS
            || self.permissions.contains_key(&wire.request_id)
        {
            let reply = protocol::permission_response(
                &wire.request_id,
                false,
                "Too many pending permission requests",
                wire.input.clone(),
            );
            let _ = self.write(&reply);
            self.projection.forget_permission(&wire.request_id);
            self.emit(AgentEvent::PermissionSettled {
                request: wire.request_id,
                timed_out: false,
            });
            return;
        }
        let title = wire
            .description
            .clone()
            .filter(|text| !text.is_empty())
            .unwrap_or_else(|| format!("{} requests permission", wire.tool_name));
        let request = PermissionRequest::new(
            wire.request_id.clone(),
            wire.tool_name,
            title,
            vec![
                PermissionOption::new(
                    "allow".into(),
                    "Allow once".into(),
                    PermissionOptionKind::AllowOnce,
                ),
                PermissionOption::new(
                    "deny".into(),
                    "Deny".into(),
                    PermissionOptionKind::RejectOnce,
                ),
            ],
        );
        self.permissions.insert(
            wire.request_id.clone(),
            PendingPermission {
                request: request.clone(),
                request_id: wire.request_id,
                input: wire.input,
                deadline: Instant::now() + PERMISSION_DEADLINE,
            },
        );
        self.gate
            .offer(self.emitter.session.clone(), request.clone());
        self.emit(AgentEvent::PermissionRequested(request));
    }

    fn command(&mut self, command: Command) {
        let (intent, completion) = match command {
            Command::Intent { intent, completion } => (intent, completion),
            Command::Steer {
                request_id,
                run_id,
                text,
                receipt_only,
            } => return self.steer(request_id, run_id, text, receipt_only),
        };
        match intent {
            SessionIntent::Prompt {
                text,
                images,
                delivery,
            } => match delivery {
                PromptDelivery::Steer => {
                    if !self.projection.turn_active() {
                        completion.fail("Claude Code turn is not active for steering".into());
                        return;
                    }
                    let frame = protocol::prompt_frame(&text, &images, self.projection.session());
                    match self.write(&frame) {
                        Ok(()) => {
                            let events = self.projection.steer_accepted(&frame);
                            self.emit_all(events);
                            completion.finish(ResponsePayload::Prompt { queued: false });
                        }
                        Err(error) => completion.fail(error),
                    }
                }
                PromptDelivery::Now => {
                    let frame = protocol::prompt_frame(&text, &images, self.projection.session());
                    match self.write(&frame) {
                        Ok(()) => {
                            let events = self.projection.prompt_accepted(&frame);
                            self.emit_all(events);
                            completion.finish(ResponsePayload::Prompt { queued: false });
                        }
                        Err(error) => completion.fail(error),
                    }
                }
                PromptDelivery::FollowUp => {
                    completion.fail("Claude Code does not implement native follow-up".into());
                }
            },
            SessionIntent::SetModel { model } => {
                let id = self.next_request_id();
                let frame = protocol::set_model_frame(&id, &model.id);
                self.checked_control(id, frame, completion, ControlCheck::SetModel(model.id));
            }
            SessionIntent::RenameSession { name } => match name {
                Some(title) if !title.trim().is_empty() => {
                    let id = self.next_request_id();
                    let frame = protocol::rename_frame(&id, title.trim());
                    self.control(id, SessionOperation::RenameSession, frame, completion);
                }
                _ => completion.fail("Claude Code cannot clear a session title".into()),
            },
            SessionIntent::Abort => {
                self.projection.set_aborted();
                let id = self.next_request_id();
                let frame = protocol::interrupt_frame(&id);
                self.control(id, SessionOperation::Abort, frame, completion);
            }
            SessionIntent::ReadSelection => {
                let id = self.next_request_id();
                let frame = protocol::settings_frame(&id);
                self.checked_control(id, frame, completion, ControlCheck::Selection);
            }
            SessionIntent::ReadThinkingLevels => {
                completion.finish(ResponsePayload::ThinkingLevels(Ok(self
                    .projection
                    .thinking_levels())));
            }
            SessionIntent::SetThinking { level } => {
                if !self.projection.thinking_levels().contains(&level) {
                    completion.fail(
                        "Claude Code did not advertise this effort for the selected model".into(),
                    );
                    return;
                }
                let id = self.next_request_id();
                let frame = protocol::effort_frame(&id, &level);
                self.checked_control(id, frame, completion, ControlCheck::SetEffort(level));
            }
            SessionIntent::SetOption(change) => {
                if change.id != MODE_OPTION || !self.projection.can_set_mode(&change.value) {
                    completion
                        .fail("Unsupported Claude Code session option or permission mode".into());
                    return;
                }
                let id = self.next_request_id();
                let frame = protocol::mode_frame(&id, &change.value);
                self.checked_control(id, frame, completion, ControlCheck::Mode(change.value));
            }
            SessionIntent::ReadModels => {
                completion.finish(ResponsePayload::Models(Ok(self
                    .projection
                    .models()
                    .to_vec())));
            }
            SessionIntent::DiscoverCommands => {
                completion.finish(ResponsePayload::Commands(Ok(self
                    .projection
                    .commands()
                    .clone())))
            }
            SessionIntent::ReadHistory { anchor } => self.read_history(anchor, completion),
            SessionIntent::DecidePermission { request, decision } => {
                self.decide_permission(&request, decision, completion);
            }
            other => {
                completion.fail(format!("Claude Code does not implement {}", other.name()));
            }
        }
    }

    fn read_history(&mut self, anchor: HistoryAnchor, completion: Completion) {
        let session = self.projection.session().to_owned();
        if session.is_empty() {
            completion.fail("Claude Code session identity is not established".into());
            return;
        }
        let path = storage::session_path(&self.home, &self.workspace, &session);
        let batch = match history::read_batch(&path, None) {
            Ok(batch) => {
                self.awaiting_first_transcript = false;
                batch
            }
            // A new CLI session can answer the bootstrap history read before
            // its first transcript write. Never mask a missing resumed file.
            Err(AgentCatalogError::SourceMissing { .. })
                if self.awaiting_first_transcript && matches!(anchor, HistoryAnchor::Head) =>
            {
                completion.finish(ResponsePayload::History(Some(
                    history::decode(&[], None).expect("empty transcript"),
                )));
                return;
            }
            Err(error) => {
                completion.fail(error.to_string());
                return;
            }
        };
        let batch = match anchor {
            HistoryAnchor::Head => batch,
            HistoryAnchor::After(id) => {
                match batch
                    .entries
                    .iter()
                    .position(|entry| entry.meta.id.as_deref() == Some(id.as_str()))
                {
                    Some(index) => HistoryBatch {
                        entries: batch.entries[index + 1..].to_vec(),
                        ..batch
                    },
                    None => {
                        completion.fail("Claude Code history anchor is absent".into());
                        return;
                    }
                }
            }
        };
        self.projection.set_session_file(Some(path));
        completion.finish(ResponsePayload::History(Some(batch)));
    }

    fn decide_permission(
        &mut self,
        request: &str,
        decision: PermissionDecision,
        completion: Completion,
    ) {
        let Some(pending) = self.permissions.remove(request) else {
            completion.fail("No Claude Code permission request is pending".into());
            return;
        };
        if !pending.request.accepts(&decision) {
            self.permissions.insert(pending.request_id.clone(), pending);
            completion
                .fail("Claude Code permission decision does not match the pending request".into());
            return;
        }
        if Instant::now() >= pending.deadline {
            self.gate.remove(&self.emitter.session, &pending.request_id);
            self.projection.forget_permission(&pending.request_id);
            let _ = self.write(&protocol::permission_response(
                &pending.request_id,
                false,
                "Permission request timed out",
                pending.input,
            ));
            completion.fail("Claude Code permission request expired".into());
            self.emit(AgentEvent::PermissionSettled {
                request: pending.request_id,
                timed_out: true,
            });
            return;
        }
        let Some(live_epoch) = self.gate.epoch() else {
            self.permissions.insert(pending.request_id.clone(), pending);
            completion.fail("No permission responder is attached".into());
            return;
        };
        let allow = matches!(&decision, PermissionDecision::Select(id) if id == "allow");
        let reply = protocol::permission_response(
            &pending.request_id,
            allow,
            "Denied by the Morino user",
            pending.input.clone(),
        );
        let gate = Arc::clone(&self.gate);
        let Some(write_result) = gate.with_current(live_epoch, || self.write(&reply)) else {
            self.permissions.insert(pending.request_id.clone(), pending);
            completion.fail("The permission responder epoch has been revoked".into());
            return;
        };
        match write_result {
            Ok(()) => {
                self.gate.remove(&self.emitter.session, &pending.request_id);
                self.projection.forget_permission(&pending.request_id);
                completion.finish(ResponsePayload::Ack);
                self.emit(AgentEvent::PermissionSettled {
                    request: pending.request_id,
                    timed_out: false,
                });
            }
            Err(error) => {
                self.permissions.insert(pending.request_id.clone(), pending);
                completion.fail(error);
            }
        }
    }

    fn control(
        &mut self,
        request_id: String,
        operation: SessionOperation,
        frame: Value,
        completion: Completion,
    ) {
        let mut completion = completion;
        completion.operation = operation;
        self.checked_control(request_id, frame, completion, ControlCheck::None);
    }

    fn checked_control(
        &mut self,
        request_id: String,
        frame: Value,
        completion: Completion,
        check: ControlCheck,
    ) {
        self.completions
            .insert(request_id.clone(), (completion, check));
        if let Err(error) = self.write(&frame)
            && let Some((completion, _)) = self.completions.remove(&request_id)
        {
            completion.fail(error);
        }
    }

    fn next_request_id(&mut self) -> String {
        self.receipt = self.receipt.saturating_add(1);
        format!("morino-{}", self.receipt)
    }

    fn exit(&mut self, code: Option<i32>) {
        if let Some(startup) = self.startup.take() {
            startup
                .send(Err(AgentStartError::Transport {
                    detail: format!(
                        "Claude Code exited before the session handshake completed (code {code:?})"
                    ),
                    phase: "handshake",
                    reason: "exited",
                }))
                .ok();
        }
        self.completions.clear();
        self.gate.clear_session(&self.emitter.session);
        let owner = self.subagents_owner();
        for steer in std::mem::take(&mut self.steers) {
            let identity = subagents::identity(&owner, &steer.run_id);
            self.control_receipt(
                &steer.request_id,
                &identity,
                ControlDeliveryState::Unknown,
                Some("Claude Code exited before the message reached a tool boundary".into()),
            );
        }
        let remaining: Vec<_> = self.permissions.drain().collect();
        for (_, pending) in remaining {
            self.emit(AgentEvent::PermissionSettled {
                request: pending.request_id,
                timed_out: false,
            });
        }
        self.emit(AgentEvent::Exited { code });
    }

    fn stderr(&mut self) {
        let tail = self.owned.channel.stderr_tail();
        if !tail.trim().is_empty() {
            self.emit(AgentEvent::Stderr(tail));
        }
    }

    fn run(mut self) {
        if let Some((native, value, steer)) = self.adopted_init.take() {
            self.projection.set_session_file(Some(storage::session_path(
                &self.home,
                &self.workspace,
                &native.session_id.0,
            )));
            let dir = subagents::SessionDir::new(&self.home, &self.workspace, &native.session_id.0);
            self.subagents.adopt_disk(&dir);
            self.subagent_dir = Some(dir);
            self.emit(AgentEvent::Session(SessionEvent::SessionLiveness(
                SessionLiveness {
                    active: true,
                    subagents_registered: true,
                },
            )));
            self.hooks_pending = Some((Instant::now(), value, native));
            self.finish_initialize(steer);
        } else {
            let _ = self.write(&protocol::initialize_frame());
        }
        let mut seen = 0u64;
        let mut stopping: Option<Instant> = None;
        let mut forced = false;
        let mut last_inspect_poll = Instant::now();
        loop {
            let mut progressed = false;
            while let Ok(line) = self.owned.lines.try_recv() {
                self.line(line);
                progressed = true;
            }
            while let Ok(command) = self.owned.commands.try_recv() {
                self.command(command);
                progressed = true;
            }
            if last_inspect_poll.elapsed() >= Duration::from_millis(500) {
                last_inspect_poll = Instant::now();
                let has_pending = !self.pending_inspects.lock_or_recover().is_empty();
                if has_pending {
                    let epoch = subagents::epoch(
                        self.projection.session(),
                        self.generation.load(Ordering::Acquire),
                    );
                    let revision = self.subagent_revision.load(Ordering::Acquire);
                    self.flush_pending_inspects(&epoch, revision);
                }
            }
            let now = Instant::now();
            let expired_ids: Vec<String> = self
                .permissions
                .iter()
                .filter(|(_, pending)| now >= pending.deadline)
                .map(|(id, _)| id.clone())
                .collect();
            for id in expired_ids {
                if let Some(pending) = self.permissions.remove(&id) {
                    self.gate.remove(&self.emitter.session, &pending.request_id);
                    self.projection.forget_permission(&pending.request_id);
                    if !self.owned.is_handoff() {
                        let _ = self.write(&protocol::permission_response(
                            &pending.request_id,
                            false,
                            "Permission request timed out",
                            pending.input,
                        ));
                    }
                    self.emit(AgentEvent::PermissionSettled {
                        request: pending.request_id,
                        timed_out: true,
                    });
                }
            }
            self.steer_deadline();
            if stopping.is_none() && self.owned.channel.stopping() {
                stopping = Some(Instant::now());
                if !self.owned.is_handoff() {
                    self.owned.close_input();
                }
            }
            let code = self.owned.try_wait();
            if let Some(code) = code {
                if self.owned.is_handoff() {
                    process::report_exit(
                        &self.owned.channel,
                        process::Exit {
                            forced: false,
                            code: Some(0),
                        },
                    );
                    return;
                }
                while let Ok(line) = self.owned.lines.try_recv() {
                    self.line(line);
                }
                while let Ok(command) = self.owned.commands.try_recv() {
                    self.command(command);
                }
                self.stderr();
                self.pending_inspects.lock_or_recover().clear();
                self.exit(code);
                process::report_exit(&self.owned.channel, process::Exit { forced, code });
                return;
            }
            if let Some(started) = stopping {
                if self.owned.is_handoff() {
                    process::report_exit(
                        &self.owned.channel,
                        process::Exit {
                            forced: false,
                            code: Some(0),
                        },
                    );
                    return;
                }
                let grace = process::GRACEFUL_STOP;
                if !forced && started.elapsed() >= grace {
                    self.owned.kill_group();
                    forced = true;
                }
                if started.elapsed() >= grace + process::FORCED_STOP {
                    let code = self.owned.try_wait().flatten();
                    self.stderr();
                    self.pending_inspects.lock_or_recover().clear();
                    self.exit(code);
                    process::report_exit(&self.owned.channel, process::Exit { forced: true, code });
                    return;
                }
            }
            if !progressed {
                self.owned
                    .channel
                    .notify
                    .wait(&mut seen, Duration::from_millis(20));
            }
        }
    }
}

fn is_builtin_mcp_tool(prefixes: &[String], tool_name: &str) -> bool {
    prefixes.iter().any(|prefix| tool_name.starts_with(prefix))
}

fn arguments(
    config: &ClaudeConfig,
    request: &AgentLaunchRequest,
    session: &str,
    resuming: bool,
) -> Result<Vec<OsString>, AgentStartError> {
    let mut arguments: Vec<OsString> = [
        "--print",
        "--input-format",
        "stream-json",
        "--output-format",
        "stream-json",
        "--verbose",
        "--include-partial-messages",
        "--permission-prompt-tool",
        "stdio",
    ]
    .into_iter()
    .map(OsString::from)
    .collect();
    if resuming {
        arguments.push("--resume".into());
        arguments.push(session.into());
    } else {
        // The adapter owns the native id from the first byte; a fresh session is
        // never discovered late from a notice that may arrive after the turn.
        arguments.push("--session-id".into());
        arguments.push(session.into());
    }
    if let Some(model) = &request.selection.model {
        if model.provider != MODEL_PROVIDER {
            return Err(AgentStartError::Unavailable {
                reason: "Unsupported Claude Code startup model provider".into(),
                hint: None,
            });
        }
        if model.id != "default" {
            arguments.push("--model".into());
            arguments.push(model.id.clone().into());
        }
    }
    if let Some(thinking) = &request.selection.thinking
        && protocol::is_effort(thinking)
    {
        arguments.push("--effort".into());
        arguments.push(thinking.as_str().into());
    }
    let has_safe_mode = config.arguments.iter().any(|arg| arg == "--safe-mode");
    let has_bypass_flag = config.arguments.iter().any(|arg| {
        arg == "--allow-dangerously-skip-permissions" || arg == "--dangerously-skip-permissions"
    });
    if !has_safe_mode && !has_bypass_flag {
        arguments.push("--allow-dangerously-skip-permissions".into());
    }
    arguments.extend(config.arguments.iter().cloned());
    // Explicit draft selection wins over configured default arguments.
    if let Some(mode) = request
        .selection
        .options
        .iter()
        .rev()
        .find(|change| change.id == MODE_OPTION)
    {
        if !protocol::known_mode(&mode.value) {
            return Err(AgentStartError::Unavailable {
                reason: "Unsupported Claude Code permission mode".into(),
                hint: None,
            });
        }
        arguments.push("--permission-mode".into());
        arguments.push(mode.value.clone().into());
    }
    if !request.mcp_servers.is_empty() {
        let mut servers = serde_json::Map::new();
        for server in &request.mcp_servers {
            servers.insert(
                server.name.clone(),
                serde_json::json!({
                    "type": "http",
                    "url": server.url,
                    "headers": {
                        "Authorization": format!("Bearer {}", server.bearer_token),
                    },
                }),
            );
        }
        let mcp_config = serde_json::json!({ "mcpServers": servers }).to_string();
        arguments.push("--mcp-config".into());
        arguments.push(mcp_config.into());
    }
    Ok(arguments)
}

fn spawn(
    config: &ClaudeConfig,
    request: &AgentLaunchRequest,
    emitter: Emitter,
    gate: Arc<PermissionGate>,
) -> Result<
    (
        SessionHandle,
        mpsc::Receiver<Result<NativeSessionIdentity, AgentStartError>>,
    ),
    AgentStartError,
> {
    let home = storage::home(config).map_err(|detail| AgentStartError::Unavailable {
        reason: detail,
        hint: Some("Set CLAUDE_CONFIG_DIR or a native home for the adapter".into()),
    })?;
    let expected = request
        .resume
        .as_ref()
        .filter(|_| request.fresh_membership_epoch.is_none())
        .map(storage::decode)
        .transpose()
        .map_err(|detail| AgentStartError::InvalidResume { detail })?;
    let resuming = expected.is_some();
    let session = match &expected {
        Some(native) => native.session_id.0.clone(),
        None => storage::mint_session_id().map_err(|detail| AgentStartError::Unavailable {
            reason: detail,
            hint: None,
        })?,
    };
    let arguments = arguments(config, request, &session, resuming)?;
    // A resume claims its exact native session before any process exists, so two
    // runtimes can never attach to the same transcript.
    let claim = match &expected {
        Some(native) => Some(storage::Claim::acquire(storage::claim_key(native)).map_err(
            |detail| AgentStartError::Unavailable {
                reason: detail,
                hint: None,
            },
        )?),
        None => None,
    };
    let expected_resume = expected.as_ref().map(|native| native.session_id.0.clone());
    let home_for_handle = home.clone();
    let (commands, command_rx) = mpsc::sync_channel(COMMAND_CAPACITY);
    let mut adopted_init: Option<(NativeSessionIdentity, Value, bool)> = None;
    let owned = {
        #[cfg(unix)]
        {
            if let Some(host) = &config.process_host {
                let adopted = if let Some(native_id) = &expected_resume {
                    let key = morino_agent_protocol::process_host::AdoptionKey {
                        agent_key: KEY.to_owned(),
                        workspace: request.workspace.clone(),
                        native_session_id: native_id.clone(),
                    };
                    host.adopt_pipes(&key).ok().flatten()
                } else {
                    None
                };
                if let Some(adopted) = adopted {
                    let (backing, stdin, pipes, meta) = process::from_adopted(adopted, command_rx)
                        .map_err(|detail| AgentStartError::Transport {
                            detail,
                            phase: "adopt",
                            reason: "io",
                        })?;
                    let init_value = meta
                        .agent_state
                        .get("init")
                        .cloned()
                        .unwrap_or_else(|| serde_json::json!({}));
                    let steer = meta
                        .agent_state
                        .get("steer")
                        .and_then(Value::as_bool)
                        .unwrap_or(false);
                    if let Some(native) = expected.clone() {
                        adopted_init = Some((native, init_value, steer));
                    }
                    process::Owned::from_backing(backing, stdin, pipes)
                } else {
                    static SEQ: AtomicU64 = AtomicU64::new(1);
                    let seq = SEQ.fetch_add(1, Ordering::Relaxed);
                    let mut argv = Vec::with_capacity(1 + arguments.len());
                    argv.push(config.executable.to_string_lossy().into_owned());
                    argv.extend(
                        arguments
                            .iter()
                            .map(|arg| arg.to_string_lossy().into_owned()),
                    );
                    let spec = morino_agent_protocol::process_host::PipesSpawnSpec {
                        id: format!("claude-{}-{seq}", std::process::id()),
                        label: KEY.to_owned(),
                        argv,
                        cwd: request.workspace.clone(),
                        env: vec![
                            (
                                "CLAUDE_CONFIG_DIR".to_owned(),
                                home.to_string_lossy().into_owned(),
                            ),
                            ("CLAUDE_CODE_ENTRYPOINT".to_owned(), "sdk-ts".to_owned()),
                        ],
                        meta: AgentHandoffMeta {
                            schema: AGENT_HANDOFF_SCHEMA,
                            agent_key: KEY.to_owned(),
                            session_id: request.session.0.clone(),
                            workspace: request.workspace.clone(),
                            native_session_id: session.clone(),
                            agent_state: serde_json::json!({}),
                        },
                    };
                    let (backing, stdin, pipes) =
                        process::spawn_supervised(host.as_ref(), spec, command_rx).map_err(
                            |detail| AgentStartError::Transport {
                                detail,
                                phase: "spawn",
                                reason: "io",
                            },
                        )?;
                    process::Owned::from_backing(backing, stdin, pipes)
                }
            } else {
                let (child, stdin, pipes) = process::spawn(
                    &config.executable,
                    &arguments,
                    &request.workspace,
                    &home,
                    command_rx,
                )
                .map_err(|detail| AgentStartError::Transport {
                    detail,
                    phase: "spawn",
                    reason: "io",
                })?;
                process::Owned::new(child, stdin, pipes)
            }
        }
        #[cfg(not(unix))]
        {
            let (child, stdin, pipes) = process::spawn(
                &config.executable,
                &arguments,
                &request.workspace,
                &home,
                command_rx,
            )
            .map_err(|detail| AgentStartError::Transport {
                detail,
                phase: "spawn",
                reason: "io",
            })?;
            process::Owned::new(child, stdin, pipes)
        }
    };
    let channel = Arc::clone(&owned.channel);
    let (startup, ready) = mpsc::sync_channel(1);
    let generation_atomic = Arc::clone(&emitter.generation);
    let generation = generation_atomic.load(Ordering::Acquire);
    let subagent_revision = Arc::new(AtomicU64::new(0));
    let pending_inspects: PendingInspectMap = Arc::new(Mutex::new(HashMap::new()));
    let steer_flag = Arc::new(AtomicBool::new(false));
    let worker = Worker {
        generation: Arc::clone(&generation_atomic),
        home,
        workspace: request.workspace.clone(),
        emitter: emitter.clone(),
        projection: Projection::new(session.clone()),
        owned,
        completions: HashMap::new(),
        permissions: HashMap::new(),
        gate: Arc::clone(&gate),
        startup: Some(startup),
        pending_initialize: None,
        receipt: 0,
        _claim: claim,
        expected_resume,
        awaiting_first_transcript: !resuming,
        subagents: subagents::Tracker::with_generation(session.clone(), generation_atomic),
        subagent_dir: None,
        subagent_revision: Arc::clone(&subagent_revision),
        pending_inspects: Arc::clone(&pending_inspects),
        hooks_pending: None,
        steer_available: false,
        steer_flag: Arc::clone(&steer_flag),
        steers: Vec::new(),
        adopted_init,
        builtin_mcp_prefixes: request
            .mcp_servers
            .iter()
            .map(|server| format!("mcp__{}__", server.name))
            .collect(),
    };
    let thread = Builder::new()
        .name("morino-claude-session".into())
        .spawn(move || worker.run())
        .map_err(|error| AgentStartError::Transport {
            detail: error.to_string(),
            phase: "spawn",
            reason: "thread",
        })?;
    channel.adopt_thread(thread);
    Ok((
        SessionHandle {
            generation,
            native: None,
            commands,
            channel,
            emitter,
            gate,
            home: home_for_handle,
            workspace: request.workspace.clone(),
            subagent_revision,
            pending_inspects,
            steer_flag,
        },
        ready,
    ))
}

/// Per-session context the observation port may use. It carries no process and
/// no command authority beyond the session's own bounded queue.
struct ControlSession {
    native: String,
    generation: Generation,
    home: PathBuf,
    workspace: PathBuf,
    commands: SyncSender<Command>,
    channel: Arc<process::Channel>,
    emitter: Emitter,
    revision: Arc<AtomicU64>,
    pending_inspects: PendingInspectMap,
    steer: Arc<AtomicBool>,
}

impl ControlSession {
    fn dir(&self) -> subagents::SessionDir {
        subagents::SessionDir::new(&self.home, &self.workspace, &self.native)
    }

    fn epoch(&self) -> String {
        subagents::epoch(&self.native, self.generation)
    }

    fn emit(&self, kind: AgentEvent) {
        self.emitter.push(kind, true);
    }
}

/// Active subagent port. Refresh and inspection read the agent's own files;
/// only discovery goes through the live worker.
struct SubagentControl {
    sessions: HashMap<SessionId, ControlSession>,
    receipts: Arc<AtomicU64>,
}

impl SubagentControl {
    fn receipt(&self) -> Receipt {
        let sequence = self
            .receipts
            .fetch_add(1, Ordering::Relaxed)
            .saturating_add(1);
        Receipt::new(format!("claude-subagents:{sequence}"))
    }

    fn context(&self, session: &SessionId) -> Result<&ControlSession, AgentCommandError> {
        self.sessions
            .get(session)
            .ok_or_else(|| AgentCommandError::NotRunning {
                session_id: session.clone(),
            })
    }

    fn validate_target(
        &self,
        session: &SessionId,
        target: &ObservationTarget,
    ) -> Result<&ControlSession, AgentCommandError> {
        let context = self.context(session)?;
        if !subagents::owns(&context.native, target) || target.epoch != context.epoch() {
            return Err(AgentCommandError::InvalidCommand);
        }
        Ok(context)
    }

    fn emit_observation(&self, context: &ControlSession, event: ObservationEvent) {
        context.emit(AgentEvent::Session(SessionEvent::Subagents(
            SubagentEvent::Observation(event),
        )));
    }
}

impl SubagentObserver for SubagentControl {
    fn validate(
        &mut self,
        session: &SessionId,
        action: &SubagentAction,
    ) -> Result<(), AgentCommandError> {
        match action {
            SubagentAction::Refresh => self.context(session).map(|_| ()),
            SubagentAction::Inspect(SubagentInspectionRequest::Observation(request)) => {
                if request.limit == 0 || request.limit > subagents::MAX_MESSAGES {
                    return Err(AgentCommandError::InvalidCommand);
                }
                self.validate_target(session, &request.target).map(|_| ())
            }
            SubagentAction::Steer(request) => {
                let context = self.validate_target(session, &request.target)?;
                if !context.steer.load(Ordering::Acquire) {
                    return Err(AgentCommandError::Unsupported {
                        capability: Capability::SubagentControl,
                    });
                }
                if request.message.len() > MAX_STEER_TEXT_BYTES
                    || (!request.receipt_only && request.message.trim().is_empty())
                {
                    return Err(AgentCommandError::InvalidCommand);
                }
                Ok(())
            }
        }
    }

    fn discover(&mut self, session: &SessionId) -> Result<Receipt, AgentCommandError> {
        let receipt = self.receipt();
        let context = self.context(session)?;
        let completion = Completion {
            emitter: context.emitter.clone(),
            receipt: receipt.clone(),
            operation: SessionOperation::DiscoverCommands,
            finished: false,
        };
        if let Err(error) = context.commands.try_send(Command::Intent {
            intent: SessionIntent::DiscoverCommands,
            completion,
        }) {
            let (mut command, full) = match error {
                mpsc::TrySendError::Full(Command::Intent { completion, .. }) => (completion, true),
                mpsc::TrySendError::Disconnected(Command::Intent { completion, .. }) => {
                    (completion, false)
                }
                _ => {
                    return Err(AgentCommandError::Disconnected {
                        session_id: session.clone(),
                    });
                }
            };
            command.finished = true;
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
        Ok(receipt)
    }

    fn refresh(&mut self, session: &SessionId) -> Result<Receipt, AgentCommandError> {
        let context = self.context(session)?;
        let revision = context
            .revision
            .fetch_add(1, Ordering::AcqRel)
            .saturating_add(1);
        let snapshot = subagents::disk_snapshot(
            &context.dir(),
            &context.native,
            &context.epoch(),
            revision,
            context.steer.load(Ordering::Acquire),
        );
        self.emit_observation(context, ObservationEvent::Snapshot(snapshot));
        Ok(self.receipt())
    }

    fn inspect(
        &mut self,
        session: &SessionId,
        request: SubagentInspectionRequest,
    ) -> Result<Receipt, AgentCommandError> {
        let SubagentInspectionRequest::Observation(request) = request;
        let context = self.validate_target(session, &request.target)?;
        let revision = context.revision.load(Ordering::Acquire);
        let inspection = subagents::inspect(
            &request,
            &context.dir(),
            &context.native,
            &context.epoch(),
            revision,
            None,
        );
        let source = serde_json::to_string(&inspection.reply).unwrap_or_default();
        let is_terminal = matches!(
            inspection.reply.status,
            Some(
                morino_domain::session::subagents::SubagentState::Complete
                    | morino_domain::session::subagents::SubagentState::Failed
                    | morino_domain::session::subagents::SubagentState::Stopped
                    | morino_domain::session::subagents::SubagentState::Rejected
            )
        );
        if inspection.reply.history.is_none() && !is_terminal {
            let mut pending = context.pending_inspects.lock_or_recover();
            let run_id = &request.target.identity.run_id;
            pending.retain(|id, (existing, _)| {
                id != &request.request_id && existing.target.identity.run_id != *run_id
            });
            while pending.len() >= MAX_PENDING_INSPECTS {
                let Some(evict) = pending.keys().next().cloned() else {
                    break;
                };
                pending.remove(&evict);
            }
            pending.insert(request.request_id.clone(), (request, Some(source.clone())));
        }
        self.emit_observation(
            context,
            ObservationEvent::Inspection(Some(Box::new(ObservationInspection {
                history: inspection.history,
                reply: inspection.reply,
                source,
            }))),
        );
        Ok(self.receipt())
    }

    fn unsubscribe(&mut self, session: &SessionId, request_id: &str) {
        if let Some(context) = self.sessions.get(session) {
            context
                .pending_inspects
                .lock_or_recover()
                .remove(request_id);
        }
    }

    fn steer(
        &mut self,
        session: &SessionId,
        request: ObservationSteerRequest,
    ) -> Result<Receipt, AgentCommandError> {
        let context = self.validate_target(session, &request.target)?;
        if !context.steer.load(Ordering::Acquire) {
            return Err(AgentCommandError::Unsupported {
                capability: Capability::SubagentControl,
            });
        }
        if request.message.len() > MAX_STEER_TEXT_BYTES
            || (!request.receipt_only && request.message.trim().is_empty())
        {
            return Err(AgentCommandError::InvalidCommand);
        }
        let receipt = self.receipt();
        if let Err(error) = context.commands.try_send(Command::Steer {
            request_id: request.request_id,
            run_id: request.target.identity.run_id,
            text: request.message,
            receipt_only: request.receipt_only,
        }) {
            return Err(match error {
                mpsc::TrySendError::Full(_) => AgentCommandError::Backpressure {
                    session_id: session.clone(),
                    capacity: COMMAND_CAPACITY,
                },
                mpsc::TrySendError::Disconnected(_) => AgentCommandError::Disconnected {
                    session_id: session.clone(),
                },
            });
        }
        context.channel.signal();
        Ok(receipt)
    }
}

struct SessionHandle {
    generation: Generation,
    native: Option<NativeSessionIdentity>,
    commands: SyncSender<Command>,
    channel: Arc<process::Channel>,
    emitter: Emitter,
    gate: Arc<PermissionGate>,
    home: PathBuf,
    workspace: PathBuf,
    subagent_revision: Arc<AtomicU64>,
    pending_inspects: PendingInspectMap,
    steer_flag: Arc<AtomicBool>,
}

struct PreparedClaude {
    session: SessionId,
    handle: Option<SessionHandle>,
    native: NativeSessionIdentity,
}

impl Drop for PreparedClaude {
    fn drop(&mut self) {
        if let Some(mut handle) = self.handle.take() {
            let _ = handle.stop(Duration::from_millis(300));
        }
    }
}

impl SessionHandle {
    fn accepting(&self, session: &SessionId) -> bool {
        self.channel.running.load(Ordering::Acquire)
            && !self.channel.stopping()
            && *self.channel.admission.lock_or_recover()
            && self.emitter.session == *session
    }

    fn stop(&mut self, timeout: Duration) -> Option<process::Exit> {
        self.channel.stop(timeout)
    }
}

/// Native Claude Code host. Construction and identity reads perform no
/// subprocess work.
pub struct ClaudeHost {
    config: ClaudeConfig,
    handles: HashMap<SessionId, SessionHandle>,
    generations: HashMap<SessionId, Generation>,
    started: HashSet<SessionId>,
    sink: Arc<Sink>,
    identities: HashMap<SessionId, LogContext>,
    permission_consumer: PermissionConsumer,
    receipt: u64,
    control: Option<SubagentControl>,
    subagent_receipts: Arc<AtomicU64>,
}

impl ClaudeHost {
    /// Check the same payload bounds before immediate or queued admission.
    pub fn validate_prompt(intent: &SessionIntent) -> Result<(), AgentCommandError> {
        if matches!(intent, SessionIntent::Prompt { text, .. } if text.len() > MAX_PROMPT_BYTES) {
            return Err(AgentCommandError::Rejected {
                code: Some("input_too_large".into()),
                message: "Claude Code prompt exceeds the 64 KiB input bound".into(),
            });
        }
        if let SessionIntent::Prompt { images, .. } = intent
            && (images.len() > 8
                || images
                    .iter()
                    .any(|image| !tools::valid_image(&image.mime_type, image.data.len()))
                || images.iter().map(|image| image.data.len()).sum::<usize>() > 3 * 1024 * 1024)
        {
            return Err(AgentCommandError::Rejected {
                code: Some("invalid_images".into()),
                message: "Claude Code images exceed supported MIME/count/byte bounds".into(),
            });
        }
        Ok(())
    }

    pub fn new(config: ClaudeConfig) -> Self {
        Self {
            config,
            handles: HashMap::new(),
            generations: HashMap::new(),
            started: HashSet::new(),
            sink: Arc::new(Sink::new()),
            identities: HashMap::new(),
            permission_consumer: PermissionConsumer::default(),
            receipt: 0,
            control: None,
            subagent_receipts: Arc::new(AtomicU64::new(0)),
        }
    }

    fn reap(&mut self, session: &SessionId) {
        let finished = self
            .handles
            .get(session)
            .is_some_and(|handle| !handle.channel.running.load(Ordering::Acquire));
        if finished && let Some(mut handle) = self.handles.remove(session) {
            let _ = handle.stop(Duration::from_millis(50));
        }
    }
}

impl AgentRuntimeHost for ClaudeHost {
    fn bind_session_identity(&mut self, session: &SessionId, context: LogContext) {
        self.identities.insert(session.clone(), context);
    }

    fn set_event_ready_wake(&mut self, wake: Option<AgentWake>) {
        *self.sink.wake.lock_or_recover() = wake;
    }

    fn set_permission_consumer(&mut self, consumer: PermissionConsumer) {
        self.permission_consumer = consumer.clone();
        for handle in self.handles.values() {
            handle.gate.set_consumer(consumer.clone());
        }
    }

    fn status(&self, session: &SessionId) -> AgentStatus {
        match self.handles.get(session) {
            Some(handle) if handle.channel.running.load(Ordering::Acquire) => {
                if handle.channel.stopping() {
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

    fn has_pending_cleanup(&self) -> bool {
        self.handles.values().any(|handle| {
            !handle.channel.running.load(Ordering::Acquire) || handle.channel.stopping()
        })
    }

    fn has_pending_exit(&self, session: &SessionId, generation: u64) -> bool {
        self.handles.get(session).is_some_and(|handle| {
            handle.generation == generation
                && (!handle.channel.running.load(Ordering::Acquire) || handle.channel.stopping())
        }) || self
            .sink
            .queue
            .lock_or_recover()
            .events
            .iter()
            .any(|(env, _)| {
                env.session_id == *session
                    && env.generation == generation
                    && matches!(env.kind, AgentEvent::Exited { .. })
            })
    }

    fn start(&mut self, request: AgentLaunchRequest) -> Result<AgentStartResult, AgentStartError> {
        for session in self.handles.keys().cloned().collect::<Vec<_>>() {
            self.reap(&session);
        }
        if let Some(handle) = self.handles.get(&request.session) {
            if handle.accepting(&request.session)
                && let Some(native) = &handle.native
            {
                return Ok(AgentStartResult::new(handle.generation, native.clone()));
            }
            return Err(AgentStartError::Stopping {
                session_id: request.session,
                generation: handle.generation,
            });
        }
        if self.started.contains(&request.session)
            && request.resume.is_none()
            && request.fresh_membership_epoch.is_none()
        {
            return Err(AgentStartError::InvalidResume {
                detail:
                    "Claude Code context already exists; an explicit native locator is required"
                        .into(),
            });
        }
        if self.handles.len() >= SESSION_CAPACITY {
            return Err(AgentStartError::Capacity {
                capacity: SESSION_CAPACITY,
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
                reason: "Claude Code generation exhausted".into(),
                hint: None,
            })?;
        self.generations.insert(session.clone(), generation);
        let producer = self
            .identities
            .remove(&session)
            .map(|context| ObservationProducer::default().with_session_identity(&context))
            .unwrap_or_default();
        let emitter = Emitter::live(
            Arc::clone(&self.sink),
            session.clone(),
            generation,
            producer,
        );
        let gate = Arc::new(PermissionGate::with_consumer(
            self.permission_consumer.clone(),
        ));
        let (mut handle, ready) = spawn(&self.config, &request, emitter, gate)?;
        handle.generation = generation;
        self.handles.insert(session.clone(), handle);
        let initialized = match ready.recv_timeout(self.config.startup_timeout) {
            Ok(result) => result,
            Err(_) => Err(AgentStartError::Transport {
                detail: "Claude Code initialization timed out".into(),
                phase: "handshake",
                reason: "timeout",
            }),
        };
        match initialized {
            Ok(native) => {
                let handle = self.handles.get_mut(&session).expect("owned startup");
                handle.native = Some(native.clone());
                self.started.insert(session);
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

    fn prepare_start(
        &self,
        request: &AgentLaunchRequest,
        preparation: StartPreparation,
    ) -> Option<Result<Box<dyn Any + Send>, AgentStartError>> {
        let session = request.session.clone();
        let producer = preparation
            .identity
            .as_ref()
            .or_else(|| self.identities.get(&session))
            .map(|context| ObservationProducer::default().with_session_identity(context))
            .unwrap_or_default();
        let emitter = Emitter::buffered(session.clone(), producer);
        let gate = Arc::new(PermissionGate::with_consumer(
            preparation.permission_consumer,
        ));
        let (mut handle, ready) = match spawn(&self.config, request, emitter, gate) {
            Ok(pair) => pair,
            Err(error) => return Some(Err(error)),
        };
        let initialized = match ready.recv_timeout(self.config.startup_timeout) {
            Ok(result) => result,
            Err(_) => Err(AgentStartError::Transport {
                detail: "Claude Code initialization timed out".into(),
                phase: "handshake",
                reason: "timeout",
            }),
        };
        match initialized {
            Ok(native) => Some(Ok(Box::new(PreparedClaude {
                session,
                handle: Some(handle),
                native,
            }) as Box<dyn Any + Send>)),
            Err(error) => {
                let _ = handle.stop(Duration::from_millis(300));
                Some(Err(error))
            }
        }
    }

    fn install_start(
        &mut self,
        request: AgentLaunchRequest,
        prepared: PreparedStart,
    ) -> Result<AgentStartResult, AgentStartError> {
        let mut prepared = prepared
            .into_payload()
            .downcast::<PreparedClaude>()
            .map_err(|_| AgentStartError::InvalidResume {
                detail: "Prepared Claude Code start belongs to another adapter".into(),
            })?;
        if prepared.session != request.session {
            return Err(AgentStartError::InvalidResume {
                detail: "Prepared Claude Code connection belongs to another session".into(),
            });
        }
        for session in self.handles.keys().cloned().collect::<Vec<_>>() {
            self.reap(&session);
        }
        if let Some(handle) = self.handles.get(&request.session) {
            if handle.accepting(&request.session)
                && let Some(native) = &handle.native
            {
                return Ok(AgentStartResult::new(handle.generation, native.clone()));
            }
            return Err(AgentStartError::Stopping {
                session_id: request.session,
                generation: handle.generation,
            });
        }
        if self.started.contains(&request.session)
            && request.resume.is_none()
            && request.fresh_membership_epoch.is_none()
        {
            return Err(AgentStartError::InvalidResume {
                detail:
                    "Claude Code context already exists; an explicit native locator is required"
                        .into(),
            });
        }
        if self.handles.len() >= SESSION_CAPACITY {
            return Err(AgentStartError::Capacity {
                capacity: SESSION_CAPACITY,
            });
        }
        let session = request.session;
        let generation = self
            .generations
            .get(&session)
            .copied()
            .unwrap_or(0)
            .checked_add(1)
            .ok_or_else(|| AgentStartError::Unavailable {
                reason: "Claude Code generation exhausted".into(),
                hint: None,
            })?;
        self.generations.insert(session.clone(), generation);
        self.identities.remove(&session);
        let mut handle = prepared
            .handle
            .take()
            .ok_or_else(|| AgentStartError::Unavailable {
                reason: "Prepared Claude Code connection was already consumed".into(),
                hint: None,
            })?;
        let native = prepared.native.clone();
        handle.generation = generation;
        handle.native = Some(native.clone());
        handle.gate.set_consumer(self.permission_consumer.clone());
        handle
            .emitter
            .install(Arc::clone(&self.sink), generation, &native.session_id.0);
        self.handles.insert(session.clone(), handle);
        self.started.insert(session);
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
            AgentStatus::Running { .. } => {}
        }
        intent.validate_command_target(crate::capabilities())?;
        if let Some(capability) = intent.required_capability()
            && !crate::capabilities().supports(capability)
        {
            return Err(AgentCommandError::Unsupported { capability });
        }
        if matches!(&intent, SessionIntent::RenameSession { name: None }) {
            return Err(AgentCommandError::Rejected {
                code: Some("title_required".into()),
                message: "Claude Code cannot clear a session title".into(),
            });
        }
        if let SessionIntent::DecidePermission { request, decision } = &intent
            && !self
                .handles
                .get(session)
                .is_some_and(|handle| handle.gate.accepts(session, request, decision))
        {
            return Err(AgentCommandError::InvalidCommand);
        }
        Self::validate_prompt(&intent)?;
        self.receipt = self
            .receipt
            .checked_add(1)
            .ok_or(AgentCommandError::InvalidCommand)?;
        let receipt = Receipt::new(format!("claude:{}", self.receipt));
        let handle =
            self.handles
                .get_mut(session)
                .ok_or_else(|| AgentCommandError::NotRunning {
                    session_id: session.clone(),
                })?;
        if !handle.accepting(session) {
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
        if let Err(error) = handle
            .commands
            .try_send(Command::Intent { intent, completion })
        {
            let (mut completion, full) = match error {
                mpsc::TrySendError::Full(Command::Intent { completion, .. }) => (completion, true),
                mpsc::TrySendError::Disconnected(Command::Intent { completion, .. }) => {
                    (completion, false)
                }
                _ => {
                    return Err(AgentCommandError::Disconnected {
                        session_id: session.clone(),
                    });
                }
            };
            completion.finished = true;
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
        handle.channel.signal();
        Ok(receipt)
    }

    fn extension_response_typed(
        &mut self,
        _session: &SessionId,
        _reply: ExtensionReply,
    ) -> Result<(), AgentCommandError> {
        Err(AgentCommandError::Unsupported {
            capability: Capability::ExtensionUi,
        })
    }

    fn stop(&mut self, session: &SessionId, timeout: Duration) -> AgentStopOutcome {
        let Some(handle) = self.handles.get_mut(session) else {
            return AgentStopOutcome::NotRunning {
                session_id: session.clone(),
            };
        };
        let generation = handle.generation;
        match handle.stop(timeout) {
            Some(exit) => {
                self.handles.remove(session);
                if exit.forced {
                    AgentStopOutcome::Forced {
                        session_id: session.clone(),
                        generation,
                        code: exit.code,
                    }
                } else {
                    AgentStopOutcome::Stopped {
                        session_id: session.clone(),
                        generation,
                        code: exit.code,
                    }
                }
            }
            None => AgentStopOutcome::TimedOut {
                session_id: session.clone(),
                generation,
            },
        }
    }

    fn poll(&mut self) -> Vec<AgentEnvelope> {
        self.sink.drain()
    }

    fn subagents(&mut self) -> Option<&mut dyn SubagentObserver> {
        let mut sessions = HashMap::new();
        for (id, handle) in &self.handles {
            let Some(native) = &handle.native else {
                continue;
            };
            if !handle.accepting(id) {
                continue;
            }
            sessions.insert(
                id.clone(),
                ControlSession {
                    native: native.session_id.0.clone(),
                    generation: handle.generation,
                    home: handle.home.clone(),
                    workspace: handle.workspace.clone(),
                    commands: handle.commands.clone(),
                    channel: Arc::clone(&handle.channel),
                    emitter: handle.emitter.clone(),
                    revision: Arc::clone(&handle.subagent_revision),
                    pending_inspects: Arc::clone(&handle.pending_inspects),
                    steer: Arc::clone(&handle.steer_flag),
                },
            );
        }
        self.control = Some(SubagentControl {
            sessions,
            receipts: Arc::clone(&self.subagent_receipts),
        });
        self.control
            .as_mut()
            .map(|control| control as &mut dyn SubagentObserver)
    }
}

impl Drop for ClaudeHost {
    fn drop(&mut self) {
        for handle in self.handles.values_mut() {
            let _ = handle.stop(Duration::from_millis(250));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use morino_domain::session::subagents::observation::ObservationInspectRequest;

    #[test]
    fn pending_inspects_registers_without_history_and_unsubscribe_removes() {
        let temp = tempfile::tempdir().unwrap();
        let home = temp.path().join("home");
        let workspace = temp.path().join("ws");
        std::fs::create_dir_all(&workspace).unwrap();
        let dir = subagents::SessionDir::new(&home, &workspace, "parent-1");
        let epoch = subagents::epoch("parent-1", 1);

        let pending_inspects: PendingInspectMap = Arc::new(Mutex::new(HashMap::new()));
        let req = ObservationInspectRequest {
            request_id: "claude-sub-1".into(),
            target: ObservationTarget {
                identity: ObservationIdentity {
                    owner_session_uuid: "parent-1".into(),
                    provider_id: KEY.into(),
                    run_id: "task-1".into(),
                    node_id: "task-1".into(),
                },
                epoch: epoch.clone(),
            },
            limit: 50,
        };
        let initial = subagents::inspect(&req, &dir, "parent-1", &epoch, 1, None);
        assert!(initial.reply.history.is_none());
        let initial_source = serde_json::to_string(&initial.reply).unwrap();
        pending_inspects
            .lock_or_recover()
            .insert(req.request_id.clone(), (req.clone(), Some(initial_source)));

        // Unchanged while transcript is absent: keeps pending with no duplicate emission.
        assert!(
            reconcile_pending_inspects(&pending_inspects, &dir, "parent-1", &epoch, 1).is_empty()
        );
        assert_eq!(pending_inspects.lock_or_recover().len(), 1);

        // Once the child transcript appears on disk, emits with same request_id + history
        // and removes the pending entry so native HistoryWatch takes over.
        let path = dir.transcript("task-1");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(
            &path,
            format!(
                "{}\n",
                serde_json::json!({
                    "isSidechain": true,
                    "agentId": "task-1",
                    "sessionId": "parent-1",
                    "type": "assistant",
                    "uuid": "u1",
                    "message": { "role": "assistant", "content": [{ "type": "text", "text": "hello" }] }
                })
            ),
        )
        .unwrap();
        let emitted = reconcile_pending_inspects(&pending_inspects, &dir, "parent-1", &epoch, 2);
        assert_eq!(emitted.len(), 1);
        assert_eq!(emitted[0].reply.request_id, "claude-sub-1");
        assert!(emitted[0].reply.history.is_some());
        assert!(pending_inspects.lock_or_recover().is_empty());

        // Explicit unsubscribe drops pending requests before any later emission.
        let req2 = ObservationInspectRequest {
            request_id: "claude-sub-2".into(),
            target: ObservationTarget {
                identity: ObservationIdentity {
                    owner_session_uuid: "parent-1".into(),
                    provider_id: KEY.into(),
                    run_id: "task-2".into(),
                    node_id: "task-2".into(),
                },
                epoch: epoch.clone(),
            },
            limit: 50,
        };
        pending_inspects
            .lock_or_recover()
            .insert(req2.request_id.clone(), (req2.clone(), None));
        pending_inspects.lock_or_recover().remove(&req2.request_id);
        assert!(
            reconcile_pending_inspects(&pending_inspects, &dir, "parent-1", &epoch, 3).is_empty()
        );
    }

    #[test]
    fn mcp_config_and_builtin_prefix_matching() {
        let config = ClaudeConfig {
            executable: "claude".into(),
            startup_timeout: Duration::from_secs(10),
            native_home: None,
            arguments: Vec::new(),
            process_host: None,
        };
        let empty = AgentLaunchRequest::new(SessionId::new("claude-mcp-empty"), "/tmp");
        let empty_args = arguments(&config, &empty, "sess-1", false).unwrap();
        assert!(!empty_args.iter().any(|arg| arg == "--mcp-config"));

        let request = AgentLaunchRequest::new(SessionId::new("claude-mcp"), "/tmp")
            .with_mcp_servers(vec![morino_agent_protocol::BuiltinMcpServer {
                name: "morino".into(),
                url: "http://127.0.0.1:43210/mcp".into(),
                bearer_token: "tok-abc".into(),
            }]);
        let args = arguments(&config, &request, "sess-1", false).unwrap();
        let idx = args
            .iter()
            .position(|arg| arg == "--mcp-config")
            .expect("missing --mcp-config");
        let encoded: Value = serde_json::from_str(&args[idx + 1].to_string_lossy()).unwrap();
        assert_eq!(encoded["mcpServers"]["morino"]["type"], "http");
        assert_eq!(
            encoded["mcpServers"]["morino"]["url"],
            "http://127.0.0.1:43210/mcp"
        );
        assert_eq!(
            encoded["mcpServers"]["morino"]["headers"]["Authorization"],
            "Bearer tok-abc"
        );

        let prefixes = vec!["mcp__morino__".to_owned()];
        assert!(is_builtin_mcp_tool(
            &prefixes,
            "mcp__morino__morino_list_workspaces"
        ));
        assert!(!is_builtin_mcp_tool(&prefixes, "Bash"));
        assert!(!is_builtin_mcp_tool(&prefixes, "mcp__other__tool"));
    }
}
