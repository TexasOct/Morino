use std::{
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering},
        mpsc,
    },
    time::{Duration, Instant},
};

use agent_client_protocol::{
    AcpAgentConfig, Agent, ByteStreams, Client, ConnectTo, schema::ProtocolVersion, v1::schema::*,
};
use morino_agent_protocol::process_host::{AGENT_HANDOFF_SCHEMA, AgentHandoffMeta};
use morino_domain::session::permission::PermissionDecision;
use tokio::sync::Notify;

use crate::{
    connection::{
        COALESCE_UPDATE_BYTES, ConfigurationError, EVENT_BYTES, Event, EventWake, Queued,
        SessionOptions,
    },
    permissions::{CAPACITY, Permissions, Registered},
    process::Process,
    storage::ReplayCapture,
};

pub(crate) enum Command {
    Prompt {
        id: u64,
        content: Vec<ContentBlock>,
    },
    SetConfiguration {
        id: u64,
        config_id: SessionConfigId,
        value: SessionConfigOptionValue,
    },
    SetMode {
        id: u64,
        mode: SessionModeId,
    },
    DecidePermission {
        id: u64,
        request: String,
        decision: PermissionDecision,
    },
    ApprovePendingPermissions,
}

fn v1_http_mcp_servers(servers: &[morino_agent_protocol::BuiltinMcpServer]) -> Vec<McpServer> {
    servers
        .iter()
        .map(|server| {
            McpServer::Http(
                McpServerHttp::new(server.name.clone(), server.url.clone()).headers(vec![
                    HttpHeader::new("Authorization", format!("Bearer {}", server.bearer_token)),
                ]),
            )
        })
        .collect()
}

#[derive(Clone)]
pub(crate) struct Shared {
    pub events: async_channel::Sender<Queued>,
    pub bytes: Arc<AtomicUsize>,
    pub pending: Arc<AtomicU64>,
    pub in_flight_prompts: Arc<Mutex<Vec<u64>>>,
    pub cancel_requested: Arc<AtomicU64>,
    pub configuration: Arc<AtomicU64>,
    pub wake: Arc<Mutex<Option<EventWake>>>,
    pub fatal: async_channel::Sender<String>,
    pub failed: Arc<AtomicBool>,
    pub backpressure_exceeded: Arc<AtomicBool>,
    pub auto_approve: Arc<AtomicBool>,
    pub physical_exit: Arc<Mutex<Option<Option<i32>>>>,
    pub permission_terminal: Arc<Mutex<Vec<Queued>>>,
    pub permission_slots: Arc<AtomicUsize>,
    pub subagents: Arc<Mutex<crate::v2::subagents::V2SubagentTracker>>,
    pub subagents_notified: Arc<AtomicBool>,
    pub order: Arc<AtomicU64>,
    pub event_lock: Arc<Mutex<()>>,
    pub space_notify: Arc<Notify>,
}

impl Shared {
    pub(crate) fn fail(&self, message: &str) -> agent_client_protocol::Error {
        if matches!(
            message,
            "ACP event queue is unavailable" | "ACP event bytes exceed capacity"
        ) {
            self.backpressure_exceeded.store(true, Ordering::Release);
        }
        if !self.failed.swap(true, Ordering::AcqRel) {
            let _ = self.fatal.try_send(message.into());
        }
        self.space_notify.notify_waiters();
        agent_client_protocol::Error::internal_error().data(message.to_owned())
    }
    pub(crate) fn is_last_in_flight_prompt(&self, id: u64) -> bool {
        let in_flight = self
            .in_flight_prompts
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        in_flight.is_empty() || in_flight.as_slice() == [id]
    }

    pub(crate) fn signal(&self) {
        let wake = self.wake.lock().unwrap_or_else(|e| e.into_inner()).clone();
        if let Some(wake) = wake {
            wake();
        }
    }

    fn measure_event(
        &self,
        event: &Event,
        bytes: usize,
    ) -> Result<usize, agent_client_protocol::Error> {
        let measured = match event {
            Event::Update(_) => None,
            Event::SessionStarted(response) => Some(serde_json::to_vec(response)),
            Event::ConfigurationFinished { result, .. } => Some(match result {
                Ok(response) => serde_json::to_vec(response),
                Err(ConfigurationError::Rejected { code, message }) => {
                    serde_json::to_vec(&(code, message))
                }
                Err(ConfigurationError::Unknown { message }) => serde_json::to_vec(message),
            }),
            Event::ModeFinished { mode, result, .. } => Some(match result {
                Ok(()) => serde_json::to_vec(mode),
                Err(ConfigurationError::Rejected { code, message }) => {
                    serde_json::to_vec(&(mode, code, message))
                }
                Err(ConfigurationError::Unknown { message }) => {
                    serde_json::to_vec(&(mode, message))
                }
            }),
            Event::PromptFinished { result, .. } => Some(serde_json::to_vec(result)),
            Event::PermissionDenied { session } | Event::ForeignSession { session } => {
                Some(serde_json::to_vec(session))
            }
            Event::AutoApprovedTool { id, title } => Some(serde_json::to_vec(&(id, title))),
            Event::PermissionRequested(request) => Some(serde_json::to_vec(&(
                &request.id,
                &request.tool,
                &request.title,
                request
                    .options
                    .iter()
                    .map(|o| (&o.id, &o.label))
                    .collect::<Vec<_>>(),
            ))),
            Event::PermissionSettled { request, timed_out } => {
                Some(serde_json::to_vec(&(request, timed_out)))
            }
            Event::PermissionDecisionFinished { id, accepted } => {
                Some(serde_json::to_vec(&(id, accepted)))
            }
            Event::SubagentsChanged => return Ok(0),
            Event::Closed(result) => Some(serde_json::to_vec(result)),
        };
        match measured {
            Some(result) => Ok(result
                .map_err(|_| self.fail("ACP event cannot be serialized"))?
                .len()),
            None => Ok(bytes),
        }
    }

    pub(crate) fn emit(
        &self,
        event: Event,
        bytes: usize,
    ) -> Result<(), agent_client_protocol::Error> {
        let lock = self.event_lock.lock().unwrap_or_else(|e| e.into_inner());
        let order = self.order.fetch_add(1, Ordering::Relaxed);
        let permission_terminal = matches!(
            &event,
            Event::PermissionSettled { .. } | Event::PermissionDecisionFinished { .. }
        );
        if !permission_terminal && self.failed.load(Ordering::Acquire) {
            return Err(
                agent_client_protocol::Error::internal_error().data("ACP connection is closing")
            );
        }
        if matches!(&event, Event::SubagentsChanged) {
            return self.emit_subagents_changed(order);
        }
        let bytes = self.measure_event(&event, bytes)?;
        let finished_prompt = match &event {
            Event::PromptFinished { id, .. } => Some(*id),
            _ => None,
        };
        let finished_config = match &event {
            Event::ConfigurationFinished { id, .. } | Event::ModeFinished { id, .. } => Some(*id),
            _ => None,
        };
        if permission_terminal || finished_prompt.is_some() || finished_config.is_some() {
            // Admission reserves sixteen permission settlements and decisions,
            // plus bounded in-flight prompt completions and one settings completion.
            // Those credits are released only by poll, so fast producers cannot
            // grow this ledger.
            let mut terminal = self
                .permission_terminal
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            if terminal.len() >= 2 * CAPACITY + crate::connection::MAX_IN_FLIGHT_PROMPTS + 1 {
                return Err(self.fail("ACP terminal capacity exceeded"));
            }
            terminal.push(Queued {
                event,
                bytes: 0,
                order,
            });
            if let Some(id) = finished_prompt {
                let mut in_flight = self
                    .in_flight_prompts
                    .lock()
                    .unwrap_or_else(|e| e.into_inner());
                in_flight.retain(|&current| current != id);
                self.pending
                    .store(in_flight.last().copied().unwrap_or(0), Ordering::Release);
            }
            if let Some(id) = finished_config {
                let _ =
                    self.configuration
                        .compare_exchange(id, 0, Ordering::AcqRel, Ordering::Acquire);
            }
            drop(terminal);
            drop(lock);
            self.signal();
            return Ok(());
        }
        let previous = self.bytes.fetch_add(bytes, Ordering::AcqRel);
        if previous > 0 && previous.saturating_add(bytes) > EVENT_BYTES {
            self.bytes.fetch_sub(bytes, Ordering::AcqRel);
            return Err(self.fail("ACP event bytes exceed capacity"));
        }
        if self
            .events
            .try_send(Queued {
                event,
                bytes,
                order,
            })
            .is_err()
        {
            self.bytes.fetch_sub(bytes, Ordering::AcqRel);
            return Err(self.fail("ACP event queue is unavailable"));
        }
        drop(lock);
        self.signal();
        Ok(())
    }

    fn emit_subagents_changed(&self, order: u64) -> Result<(), agent_client_protocol::Error> {
        match self.events.try_send(Queued {
            event: Event::SubagentsChanged,
            bytes: 0,
            order,
        }) {
            Ok(()) => {
                self.signal();
                Ok(())
            }
            Err(async_channel::TrySendError::Full(_)) => {
                self.subagents_notified.store(false, Ordering::Release);
                self.signal();
                Ok(())
            }
            Err(async_channel::TrySendError::Closed(_)) => {
                self.subagents_notified.store(false, Ordering::Release);
                Err(agent_client_protocol::Error::internal_error()
                    .data("ACP event queue is unavailable"))
            }
        }
    }

    /// Bounded async backpressure for ordinary notifications: waits outside
    /// `event_lock` up to `budget` for `poll()` to drain capacity before failing.
    pub(crate) async fn emit_async(
        &self,
        mut event: Event,
        bytes: usize,
        budget: Duration,
    ) -> Result<(), agent_client_protocol::Error> {
        let bytes = self.measure_event(&event, bytes)?;
        let deadline = Instant::now() + budget;
        loop {
            let notified = self.space_notify.notified();
            tokio::pin!(notified);
            let reason = {
                let lock = self.event_lock.lock().unwrap_or_else(|e| e.into_inner());
                if self.failed.load(Ordering::Acquire) {
                    return Err(agent_client_protocol::Error::internal_error()
                        .data("ACP connection is closing"));
                }
                let previous = self.bytes.load(Ordering::Acquire);
                if previous > 0 && previous.saturating_add(bytes) > EVENT_BYTES {
                    notified.as_mut().enable();
                    drop(lock);
                    "ACP event bytes exceed capacity"
                } else {
                    let order = self.order.fetch_add(1, Ordering::Relaxed);
                    match self.events.try_send(Queued {
                        event,
                        bytes,
                        order,
                    }) {
                        Ok(()) => {
                            self.bytes.fetch_add(bytes, Ordering::AcqRel);
                            drop(lock);
                            self.signal();
                            return Ok(());
                        }
                        Err(async_channel::TrySendError::Full(queued)) => {
                            event = queued.event;
                            notified.as_mut().enable();
                            drop(lock);
                            "ACP event queue is unavailable"
                        }
                        Err(async_channel::TrySendError::Closed(_)) => {
                            return Err(self.fail("ACP event queue is unavailable"));
                        }
                    }
                }
            };
            if Instant::now() >= deadline {
                return Err(self.fail(reason));
            }
            let woke = futures_lite::future::race(
                async {
                    notified.await;
                    true
                },
                async {
                    async_io::Timer::at(deadline).await;
                    false
                },
            )
            .await;
            if !woke {
                // One final check after timeout in case poll drained concurrently.
                let lock = self.event_lock.lock().unwrap_or_else(|e| e.into_inner());
                if self.failed.load(Ordering::Acquire) {
                    return Err(agent_client_protocol::Error::internal_error()
                        .data("ACP connection is closing"));
                }
                let previous = self.bytes.load(Ordering::Acquire);
                if previous == 0 || previous.saturating_add(bytes) <= EVENT_BYTES {
                    let order = self.order.fetch_add(1, Ordering::Relaxed);
                    if self
                        .events
                        .try_send(Queued {
                            event,
                            bytes,
                            order,
                        })
                        .is_ok()
                    {
                        self.bytes.fetch_add(bytes, Ordering::AcqRel);
                        drop(lock);
                        self.signal();
                        return Ok(());
                    }
                }
                drop(lock);
                return Err(self.fail(reason));
            }
        }
    }
}

/// Exact accepted-prompt frontier for the reserved cancellation lane.
/// Publication is synchronous; no response wait is part of this ordering.
#[derive(Default)]
pub(crate) struct Cancellations {
    published: u64,
    requested: u64,
    sent: u64,
}

impl Cancellations {
    pub(crate) fn request(&mut self, target: u64, pending: u64) -> bool {
        if target == 0 || target != pending {
            return false;
        }
        self.requested = target;
        self.take_ready(pending)
    }

    pub(crate) fn published(&mut self, id: u64, pending: u64) -> bool {
        self.published = id;
        self.take_ready(pending)
    }

    fn take_ready(&mut self, pending: u64) -> bool {
        if pending != 0
            && self.requested == pending
            && self.published == pending
            && self.sent != pending
        {
            self.sent = pending;
            true
        } else {
            false
        }
    }
}

pub(crate) fn configuration_error(error: agent_client_protocol::Error) -> ConfigurationError {
    // The callback can also carry local transport/decoding failures. Do not
    // turn an internal/unknown error into proof that the setter had no effect.
    let code = error.code;
    if code == agent_client_protocol::ErrorCode::METHOD_NOT_FOUND
        || code == agent_client_protocol::ErrorCode::INVALID_PARAMS
        || code == agent_client_protocol::ErrorCode::AUTH_REQUIRED
        || code == agent_client_protocol::ErrorCode::RESOURCE_NOT_FOUND
    {
        ConfigurationError::Rejected {
            code: code.into(),
            message: error.to_string(),
        }
    } else {
        ConfigurationError::Unknown {
            message: error.to_string(),
        }
    }
}

pub(crate) fn classify_startup_error(
    error: &agent_client_protocol::Error,
    resuming: bool,
) -> StartupFailureKind {
    if error.code == agent_client_protocol::ErrorCode::AUTH_REQUIRED {
        StartupFailureKind::AuthenticationRequired
    } else if resuming && error.code == agent_client_protocol::ErrorCode::METHOD_NOT_FOUND {
        StartupFailureKind::ResumeUnsupported
    } else if resuming {
        StartupFailureKind::ResumeFailed
    } else {
        StartupFailureKind::Transport
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum StartupFailureKind {
    ResumeUnsupported,
    ResumeFailed,
    AuthenticationRequired,
    TransportClosed,
    SpawnFailed,
    Transport,
}

#[derive(Clone, Debug)]
pub(crate) struct StartupFailure {
    pub kind: StartupFailureKind,
    pub message: String,
}

pub(crate) type StartupResponse = (
    InitializeResponse,
    NewSessionResponse,
    ReplayCapture,
    bool,
    bool,
    ProtocolVersion,
);

pub(crate) struct DriverChannels {
    pub requests: async_channel::Receiver<Command>,
    pub cancelling: async_channel::Receiver<()>,
    pub stopping: async_channel::Receiver<()>,
    pub fatal: async_channel::Receiver<String>,
    pub ready: mpsc::SyncSender<Result<StartupResponse, StartupFailure>>,
    pub shared: Shared,
    pub startup_activity_ms: Arc<AtomicU64>,
    pub started_at: Instant,
}

pub(crate) async fn run(
    config: AcpAgentConfig,
    options: SessionOptions,
    channels: DriverChannels,
) -> Result<(), String> {
    let DriverChannels {
        requests,
        cancelling,
        stopping,
        fatal,
        ready,
        shared,
        startup_activity_ms,
        started_at,
    } = channels;
    // Replay precedes the load response and spills to storage, outside the live
    // queue budget. The response callback closes this receive-ordered frontier.
    let replay = Arc::new(Mutex::new(
        options.resume.as_ref().map(|_| ReplayCapture::default()),
    ));
    let permissions = Permissions::default();
    let responding_consumer = options.permission_consumer.clone();
    let permission_session = Arc::new(Mutex::new(options.resume.clone()));
    let closing_permissions = permissions.clone();
    let closing_events = shared.clone();
    let startup = ready.clone();
    let startup_kind = Arc::new(Mutex::new(None::<StartupFailureKind>));
    let (graceful_tx, graceful_rx) = async_channel::bounded::<()>(1);
    let agent_key_for_meta = options
        .agent_key
        .clone()
        .unwrap_or_else(|| "acp".to_owned());
    let local_session_for_meta = options.session_id.clone().unwrap_or_default();
    let workspace_for_meta = options.workspace.clone();
    let mut adopted_state: Option<(InitializeResponse, NewSessionResponse)> = None;
    let spawned = {
        #[cfg(unix)]
        {
            if let Some(host) = options.process_host.clone() {
                let adopt_key = options.resume.as_ref().map(|resume_id| {
                    morino_agent_protocol::process_host::AdoptionKey {
                        agent_key: agent_key_for_meta.clone(),
                        workspace: options.workspace.clone(),
                        native_session_id: resume_id.0.to_string(),
                    }
                });
                let adopted = if let Some(key) = adopt_key {
                    let host_for_adopt = Arc::clone(&host);
                    tokio::task::spawn_blocking(move || host_for_adopt.adopt_pipes(&key))
                        .await
                        .ok()
                        .and_then(Result::ok)
                        .flatten()
                } else {
                    None
                };
                if let Some(adopted) = adopted {
                    match Process::from_adopted(adopted) {
                        Ok((proc, stdin, stdout, stderr, meta)) => {
                            let is_v1 = meta
                                .agent_state
                                .get("protocolVersion")
                                .and_then(serde_json::Value::as_u64)
                                .is_none_or(|v| v == 1);
                            if is_v1
                                && let (Ok(init), Ok(session)) = (
                                    serde_json::from_value::<InitializeResponse>(
                                        meta.agent_state
                                            .get("init")
                                            .cloned()
                                            .unwrap_or(serde_json::Value::Null),
                                    ),
                                    serde_json::from_value::<NewSessionResponse>(
                                        meta.agent_state
                                            .get("session")
                                            .cloned()
                                            .unwrap_or(serde_json::Value::Null),
                                    ),
                                )
                            {
                                adopted_state = Some((init, session));
                            }
                            Ok((proc, stdin, stdout, stderr))
                        }
                        Err(err) => Err(err),
                    }
                } else {
                    static SEQ: AtomicU64 = AtomicU64::new(1);
                    let seq = SEQ.fetch_add(1, Ordering::Relaxed);
                    let mut argv = Vec::with_capacity(1 + config.arguments().len());
                    argv.push(config.command().to_string_lossy().into_owned());
                    argv.extend(config.arguments().iter().cloned());
                    let env = config
                        .environment()
                        .iter()
                        .map(|(k, v)| (k.clone(), v.clone()))
                        .collect();
                    let spec = morino_agent_protocol::process_host::PipesSpawnSpec {
                        id: format!("acp-{}-{seq}", std::process::id()),
                        label: agent_key_for_meta.clone(),
                        argv,
                        cwd: options.workspace.clone(),
                        env,
                        meta: AgentHandoffMeta {
                            schema: AGENT_HANDOFF_SCHEMA,
                            agent_key: agent_key_for_meta.clone(),
                            session_id: local_session_for_meta.clone(),
                            workspace: workspace_for_meta.clone(),
                            native_session_id: options
                                .resume
                                .as_ref()
                                .map(|id| id.0.to_string())
                                .unwrap_or_default(),
                            agent_state: serde_json::Value::Null,
                        },
                    };
                    tokio::task::spawn_blocking(move || {
                        Process::spawn_supervised(host.as_ref(), spec)
                    })
                    .await
                    .map_err(std::io::Error::other)
                    .and_then(|res| res)
                }
            } else {
                Process::spawn(&config)
            }
        }
        #[cfg(not(unix))]
        {
            Process::spawn(&config)
        }
    };
    let (process, stdin, stdout, mut stderr) = match spawned {
        Ok(spawned) => spawned,
        Err(error) => {
            let message = error.to_string();
            let _ = startup.try_send(Err(StartupFailure {
                kind: StartupFailureKind::SpawnFailed,
                message: message.clone(),
            }));
            return Err(message);
        }
    };
    let process_slot = Arc::new(Mutex::new(Some(process)));
    let meta_process = Arc::clone(&process_slot);
    let close_process = Arc::clone(&process_slot);
    let physical_exit = shared.physical_exit.clone();
    struct V1SessionClient {
        options: SessionOptions,
        requests: async_channel::Receiver<Command>,
        cancelling: async_channel::Receiver<()>,
        graceful_rx: async_channel::Receiver<()>,
        ready: mpsc::SyncSender<Result<StartupResponse, StartupFailure>>,
        shared: Shared,
        startup_activity_ms: Arc<AtomicU64>,
        started_at: Instant,
        startup_kind: Arc<Mutex<Option<StartupFailureKind>>>,
        meta_process: Arc<Mutex<Option<Process>>>,
        close_process: Arc<Mutex<Option<Process>>>,
        agent_key_for_meta: String,
        local_session_for_meta: String,
        workspace_for_meta: std::path::PathBuf,
        permissions: Permissions,
        permission_consumer: morino_domain::session::permission::PermissionConsumer,
        expected: Arc<Mutex<Option<SessionId>>>,
        replay: Arc<Mutex<Option<ReplayCapture>>>,
        adopted_state: Option<(InitializeResponse, NewSessionResponse)>,
    }
    impl ConnectTo<Agent> for V1SessionClient {
        async fn connect_to(
            self,
            agent: impl ConnectTo<Client>,
        ) -> Result<(), agent_client_protocol::Error> {
            let Self {
                options,
                requests,
                cancelling,
                graceful_rx,
                ready,
                shared,
                startup_activity_ms,
                started_at,
                startup_kind,
                meta_process,
                close_process,
                agent_key_for_meta,
                local_session_for_meta,
                workspace_for_meta,
                permissions,
                permission_consumer: responding_consumer,
                expected: permission_session,
                replay,
                adopted_state,
            } = self;
            let updates = shared.clone();
            let replay_updates = replay.clone();
            let replay_complete = replay;
            let permission_events = shared.clone();
            let permission_requests = permissions.clone();
            let expected = permission_session.clone();
            let observed = expected.clone();
            let startup_kind_driver = startup_kind.clone();
            let startup_kind_load = startup_kind.clone();
            let startup_kind_resume = startup_kind.clone();
            let startup_kind_new = startup_kind;
            Client
        .v1()
        .name("morino")
        .on_receive_notification(
            async move |update: SessionNotification, _cx| {
                let is_foreign = observed
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .as_ref()
                    .is_some_and(|expected| update.session_id != *expected);
                if is_foreign {
                    return updates
                        .emit_async(
                            Event::ForeignSession {
                                session: update.session_id,
                            },
                            0,
                            Duration::from_millis(500),
                        )
                        .await;
                }
                {
                    let mut replay = replay_updates.lock().unwrap_or_else(|e| e.into_inner());
                    if let Some(history) = replay.as_mut() {
                        // Replay is stored on disk when large and can carry whole
                        // messages or tool outputs without a single-record cap.
                        history
                            .push(&update)
                            .map_err(|detail| updates.fail(&detail))?;
                        let elapsed = started_at.elapsed().as_millis().min(u64::MAX as u128) as u64;
                        startup_activity_ms.store(elapsed, Ordering::Release);
                        return Ok(());
                    }
                }
                let bytes = serde_json::to_vec(&update)
                    .map_err(|_| updates.fail("ACP update cannot be serialized"))?
                    .len();
                updates
                    .emit_async(
                        Event::Update(Box::new(update)),
                        bytes,
                        Duration::from_millis(500),
                    )
                    .await
            },
            agent_client_protocol::on_receive_notification!(),
        )
        .on_receive_request(
            async move |request: RequestPermissionRequest, responder, cx| {
                let valid_session = permission_session
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .as_ref()
                    .is_some_and(|session| *session == request.session_id);
                if !valid_session {
                    return responder.respond(RequestPermissionResponse::new(
                        RequestPermissionOutcome::Cancelled,
                    ));
                }
                if permission_events.auto_approve.load(Ordering::Acquire)
                    && !permission_events.failed.load(Ordering::Acquire)
                    && let Some(option_id) =
                        Permissions::auto_approve_option(&request)
                {
                    permission_events
                        .emit_async(
                            Event::AutoApprovedTool {
                                id: request.tool_call.tool_call_id.to_string(),
                                title: request.tool_call.fields.title,
                            },
                            0,
                            Duration::from_millis(500),
                        )
                        .await?;
                    return responder.respond(RequestPermissionResponse::new(
                        RequestPermissionOutcome::Selected(SelectedPermissionOutcome::new(
                            option_id,
                        )),
                    ));
                }
                let Some(Registered {
                    request,
                    cancellation,
                    done,
                    deadline,
                }) = permission_requests.insert(
                    request,
                    responder,
                    responding_consumer.clone(),
                    &permission_events,
                )?
                else {
                    // Refusal explicitly queued cancellation; enqueue failures
                    // propagate instead of silently abandoning the responder.
                    return Ok(());
                };
                let token = request.id.clone();
                if let Err(error) = permission_events
                    .emit_async(
                        Event::PermissionRequested(request),
                        0,
                        Duration::from_millis(500),
                    )
                    .await
                {
                    let _ = permission_requests.settle(
                        &token,
                        PermissionDecision::Cancel,
                        &permission_events,
                    );
                    return Err(error);
                }
                let registry = permission_requests.clone();
                let events = permission_events.clone();
                // Return from the receive callback immediately. Waiting inline
                // would block the permission decision and session/cancel replies.
                cx.spawn(async move {
                    futures_lite::future::race(
                        async {
                            let _ = done.recv().await;
                        },
                        async {
                            futures_lite::future::race(cancellation.cancelled(), async {
                                async_io::Timer::at(deadline).await;
                            })
                            .await;
                            let _ = registry.settle(
                                &token,
                                PermissionDecision::Cancel,
                                &events,
                            );
                        },
                    )
                    .await;
                    Ok(())
                })
            },
            agent_client_protocol::on_receive_request!(),
        )
        .on_close(async |_cx| Err(agent_client_protocol::Error::internal_error().data("ACP agent closed its output")))
        .connect_with(agent, async move |cx| {
            let (initialized, response, history, resumed_without_replay, adopted_live_process) =
                if let Some((adopted_init, adopted_session)) = adopted_state {
                    if let Ok(mut expected_guard) = expected.lock() {
                        *expected_guard = Some(adopted_session.session_id.clone());
                    }
                    if let Ok(mut replay_guard) = replay_complete.lock() {
                        *replay_guard = None;
                    }
                    shared.emit(Event::SessionStarted(Box::new(adopted_session.clone())), 0)?;
                    (
                        adopted_init,
                        adopted_session,
                        ReplayCapture::default(),
                        true,
                        true,
                    )
                } else {
            let initialized = futures_lite::future::race(
                async {
                    cx.send_request(crate::v2::client_initialize_v1("morino"))
                    .block_task()
                    .await
                    .inspect_err(|error| {
                        *startup_kind_driver
                            .lock()
                            .unwrap_or_else(|e| e.into_inner()) =
                            Some(classify_startup_error(error, false));
                    })
                },
                async {
                    let _ = graceful_rx.recv().await;
                    Err(agent_client_protocol::Error::internal_error().data("ACP connection stopped during startup"))
                },
            )
            .await?;
            // Register before publication: block_task continuations are not a
            // receive-order barrier against notifications following the reply.
            let mcp_servers = if initialized.agent_capabilities.mcp_capabilities.http {
                v1_http_mcp_servers(&options.mcp_servers)
            } else {
                Vec::new()
            };
            let (response, history, resumed_without_replay) =
                if let Some(session) = options.resume {
                    let load_supported = initialized.agent_capabilities.load_session;
                    let resume_supported = initialized
                        .agent_capabilities
                        .session_capabilities
                        .resume
                        .is_some();
                    if !load_supported && !resume_supported {
                        *startup_kind_driver
                            .lock()
                            .unwrap_or_else(|e| e.into_inner()) =
                            Some(StartupFailureKind::ResumeUnsupported);
                        return Err(agent_client_protocol::Error::internal_error()
                            .data("ACP agent supports neither session/load nor session/resume"));
                    }
                    let mut load_outcome = if load_supported {
                        let (load_tx, load_rx) = async_channel::bounded(1);
                        let started = shared.clone();
                        let load_expected = expected.clone();
                        let load_session_id = session.clone();
                        let load_replay = replay_complete.clone();
                        let load_kind = startup_kind_load.clone();
                        let mut load_request = LoadSessionRequest::new(
                            session.clone(),
                            options.workspace.clone(),
                        );
                        if !mcp_servers.is_empty() {
                            load_request = load_request.mcp_servers(mcp_servers.clone());
                        }
                        cx.prepare_request(load_request)
                        .on_receiving_result(move |result| async move {
                            let result = result.and_then(|loaded| {
                                let response = NewSessionResponse::new(load_session_id)
                                    .modes(loaded.modes)
                                    .config_options(loaded.config_options)
                                    .meta(loaded.meta);
                                *load_expected.lock().unwrap_or_else(|e| e.into_inner()) =
                                    Some(response.session_id.clone());
                                let history = load_replay
                                    .lock()
                                    .unwrap_or_else(|e| e.into_inner())
                                    .take()
                                    .unwrap_or_default();
                                started
                                    .emit(Event::SessionStarted(Box::new(response.clone())), 0)?;
                                Ok((response, history, false))
                            });
                            if let Err(ref error) = result {
                                *load_kind.lock().unwrap_or_else(|e| e.into_inner()) =
                                    Some(classify_startup_error(error, true));
                            }
                            load_tx
                                .try_send(result)
                                .map_err(agent_client_protocol::Error::into_internal_error)
                        })?;
                        Some(
                            futures_lite::future::race(
                                async {
                                    load_rx
                                        .recv()
                                        .await
                                        .map_err(agent_client_protocol::Error::into_internal_error)
                                },
                                async {
                                    let _ = graceful_rx.recv().await;
                                    Err(agent_client_protocol::Error::internal_error()
                                        .data("ACP connection stopped during startup"))
                                },
                            )
                            .await?,
                        )
                    } else {
                        None
                    };
                    let should_resume_fallback = matches!(
                        &load_outcome,
                        Some(Err(err)) if resume_supported && err.code == agent_client_protocol::ErrorCode::METHOD_NOT_FOUND
                    );
                    if load_outcome.is_none() || should_resume_fallback {
                        if should_resume_fallback {
                            *replay_complete.lock().unwrap_or_else(|e| e.into_inner()) = None;
                        }
                        let (resume_tx, resume_rx) = async_channel::bounded(1);
                        let started = shared.clone();
                        let resume_expected = expected.clone();
                        let resume_session_id = session.clone();
                        let resume_kind = startup_kind_resume.clone();
                        let resume_replay = replay_complete.clone();
                        *resume_replay.lock().unwrap_or_else(|e| e.into_inner()) = None;
                        let mut resume_request = ResumeSessionRequest::new(
                            session.clone(),
                            options.workspace.clone(),
                        );
                        if !mcp_servers.is_empty() {
                            resume_request = resume_request.mcp_servers(mcp_servers.clone());
                        }
                        cx.prepare_request(resume_request)
                        .on_receiving_result(move |result| async move {
                            let result = result.and_then(|resumed| {
                                let response = NewSessionResponse::new(resume_session_id)
                                    .modes(resumed.modes)
                                    .config_options(resumed.config_options)
                                    .meta(resumed.meta);
                                *resume_expected.lock().unwrap_or_else(|e| e.into_inner()) =
                                    Some(response.session_id.clone());
                                started
                                    .emit(Event::SessionStarted(Box::new(response.clone())), 0)?;
                                Ok((response, ReplayCapture::default(), true))
                            });
                            if let Err(ref error) = result {
                                *resume_kind.lock().unwrap_or_else(|e| e.into_inner()) =
                                    Some(classify_startup_error(error, true));
                            }
                            resume_tx
                                .try_send(result)
                                .map_err(agent_client_protocol::Error::into_internal_error)
                        })?;
                        load_outcome = Some(
                            futures_lite::future::race(
                                async {
                                    resume_rx
                                        .recv()
                                        .await
                                        .map_err(agent_client_protocol::Error::into_internal_error)
                                },
                                async {
                                    let _ = graceful_rx.recv().await;
                                    Err(agent_client_protocol::Error::internal_error()
                                        .data("ACP connection stopped during startup"))
                                },
                            )
                            .await?,
                        );
                    }
                    load_outcome.expect("resume or load outcome")?
                } else {
                    let (session_tx, session_rx) = async_channel::bounded(1);
                    let started = shared.clone();
                    let new_kind = startup_kind_new.clone();
                    let mut new_request = NewSessionRequest::new(options.workspace);
                    if !mcp_servers.is_empty() {
                        new_request = new_request.mcp_servers(mcp_servers.clone());
                    }
                    cx.prepare_request(new_request)
                        .on_receiving_result(move |result| async move {
                            let result = result.and_then(|response| {
                                *expected.lock().unwrap_or_else(|e| e.into_inner()) =
                                    Some(response.session_id.clone());
                                started
                                    .emit(Event::SessionStarted(Box::new(response.clone())), 0)?;
                                Ok((response, ReplayCapture::default(), false))
                            });
                            if let Err(ref error) = result {
                                *new_kind.lock().unwrap_or_else(|e| e.into_inner()) =
                                    Some(classify_startup_error(error, false));
                            }
                            session_tx
                                .try_send(result)
                                .map_err(agent_client_protocol::Error::into_internal_error)
                        })?;
                    futures_lite::future::race(
                        async {
                            session_rx
                                .recv()
                                .await
                                .map_err(agent_client_protocol::Error::into_internal_error)
                        },
                        async {
                            let _ = graceful_rx.recv().await;
                            Err(agent_client_protocol::Error::internal_error()
                                .data("ACP connection stopped during startup"))
                        },
                    )
                    .await??
                };
            if let Ok(guard) = meta_process.lock()
                && let Some(proc) = guard.as_ref()
                && let (Ok(init_json), Ok(session_json)) = (
                    serde_json::to_value(&initialized),
                    serde_json::to_value(&response),
                )
            {
                proc.update_meta(AgentHandoffMeta {
                    schema: AGENT_HANDOFF_SCHEMA,
                    agent_key: agent_key_for_meta.clone(),
                    session_id: local_session_for_meta.clone(),
                    workspace: workspace_for_meta.clone(),
                    native_session_id: response.session_id.0.to_string(),
                    agent_state: serde_json::json!({
                        "protocolVersion": 1,
                        "init": init_json,
                        "session": session_json,
                    }),
                });
            }
            (initialized, response, history, resumed_without_replay, false)
                };
            let session_id = response.session_id.clone();
            let supports_close = initialized
                .agent_capabilities
                .session_capabilities
                .close
                .is_some();
            ready
                .send(Ok((
                    initialized,
                    response,
                    history,
                    resumed_without_replay,
                    adopted_live_process,
                    ProtocolVersion::V1,
                )))
                .map_err(agent_client_protocol::Error::into_internal_error)?;
            let mut cancellations = Cancellations::default();
            loop {
                // One dispatcher preserves publication order across the two
                // bounded admission lanes. A cancel targeting an unpublished
                // prompt is retained, never sent ahead of that prompt.
                if cancelling.try_recv().is_ok() {
                    let target = shared.cancel_requested.swap(0, Ordering::AcqRel);
                    if cancellations.request(target, shared.pending.load(Ordering::Acquire)) {
                        permissions.cancel_all(&shared);
                        cx.send_notification(CancelNotification::new(session_id.clone()))?;
                    }
                }
                if graceful_rx.try_recv().is_ok() {
                    permissions.cancel_all(&shared);
                    let is_handoff = close_process
                        .lock()
                        .ok()
                        .and_then(|guard| guard.as_ref().map(Process::is_handoff))
                        .unwrap_or(false);
                    if supports_close && !is_handoff {
                        let _ = futures_lite::future::race(
                            async {
                                let _ = cx
                                    .send_request(CloseSessionRequest::new(session_id.clone()))
                                    .block_task()
                                    .await;
                            },
                            async {
                                async_io::Timer::after(Duration::from_millis(500)).await;
                            },
                        )
                        .await;
                    }
                    break;
                }
                // One priority wake cannot starve an accepted prompt, even if
                // another thread continuously refills the cancellation lane.
                enum LoopInput {
                    Request(Option<Command>),
                    Cancel,
                    Stop,
                }
                let input = if graceful_rx.try_recv().is_ok() {
                    LoopInput::Stop
                } else if let Ok(command) = requests.try_recv() {
                    LoopInput::Request(Some(command))
                } else {
                    futures_lite::future::yield_now().await;
                    futures_lite::future::race(
                        async {
                            let _ = graceful_rx.recv().await;
                            LoopInput::Stop
                        },
                        futures_lite::future::race(
                            async { LoopInput::Request(requests.recv().await.ok()) },
                            async {
                                let _ = cancelling.recv().await;
                                LoopInput::Cancel
                            },
                        ),
                    )
                    .await
                };
                let command = match input {
                    LoopInput::Stop => {
                        permissions.cancel_all(&shared);
                        if supports_close && !shared.failed.load(Ordering::Acquire) {
                            let _ = futures_lite::future::race(
                                async {
                                    let _ = cx
                                        .send_request(CloseSessionRequest::new(session_id.clone()))
                                        .block_task()
                                        .await;
                                },
                                async {
                                    async_io::Timer::after(Duration::from_millis(500))
                                        .await;
                                },
                            )
                            .await;
                        }
                        break;
                    }
                    LoopInput::Request(None) => {
                        if supports_close && !shared.failed.load(Ordering::Acquire) {
                            permissions.cancel_all(&shared);
                            let _ = futures_lite::future::race(
                                async {
                                    let _ = cx
                                        .send_request(CloseSessionRequest::new(session_id.clone()))
                                        .block_task()
                                        .await;
                                },
                                async {
                                    async_io::Timer::after(Duration::from_millis(500))
                                        .await;
                                },
                            )
                            .await;
                        }
                        break;
                    }
                    LoopInput::Cancel => {
                        let target = shared.cancel_requested.swap(0, Ordering::AcqRel);
                        if cancellations.request(target, shared.pending.load(Ordering::Acquire)) {
                            permissions.cancel_all(&shared);
                            cx.send_notification(CancelNotification::new(session_id.clone()))?;
                        }
                        futures_lite::future::yield_now().await;
                        continue;
                    }
                    LoopInput::Request(Some(command)) => command,
                };
                match command {
                    Command::Prompt { id, content } => {
                        let completed = shared.clone();
                        let turn_permissions = permissions.clone();
                        cx.prepare_request(PromptRequest::new(session_id.clone(), content))
                            .on_receiving_result(move |result| async move {
                                // Only the final in-flight prompt settles turn permissions.
                                // A superseded prompt replies immediately when steered.
                                if completed.is_last_in_flight_prompt(id) {
                                    turn_permissions.cancel_all(&completed);
                                }
                                completed.emit(
                                    Event::PromptFinished {
                                        id,
                                        result: result.map_err(|error| error.to_string()),
                                    },
                                    0,
                                )?;
                                Ok(())
                            })?;
                        // on_receiving_result publishes synchronously. Only
                        // now may the reserved cancellation lane follow it.
                        if cancellations.published(id, shared.pending.load(Ordering::Acquire)) {
                            permissions.cancel_all(&shared);
                            cx.send_notification(CancelNotification::new(session_id.clone()))?;
                        }
                    }
                    Command::SetConfiguration {
                        id,
                        config_id,
                        value,
                    } => {
                        let completed = shared.clone();
                        cx.prepare_request(SetSessionConfigOptionRequest::new(
                            session_id.clone(),
                            config_id,
                            value,
                        ))
                        .on_receiving_result(
                            move |result| async move {
                                completed.emit(
                                    Event::ConfigurationFinished {
                                        id,
                                        result: result.map_err(configuration_error),
                                    },
                                    0,
                                )
                            },
                        )?;
                    }
                    Command::SetMode { id, mode } => {
                        let completed = shared.clone();
                        let requested = mode.clone();
                        cx.prepare_request(SetSessionModeRequest::new(session_id.clone(), mode))
                            .on_receiving_result(move |result| async move {
                                completed.emit(
                                    Event::ModeFinished {
                                        id,
                                        mode: requested,
                                        result: result.map(|_| ()).map_err(configuration_error),
                                    },
                                    0,
                                )
                            })?;
                    }
                    Command::DecidePermission {
                        id,
                        request,
                        decision,
                    } => {
                        let accepted = permissions.settle(&request, decision, &shared)?;
                        shared.emit(Event::PermissionDecisionFinished { id, accepted }, 0)?;
                    }
                    Command::ApprovePendingPermissions => {
                        permissions.approve_all_pending(&shared);
                    }
                }
                // Request publication is synchronous; let SDK I/O and response
                // handlers run even while either bounded lane remains ready.
                futures_lite::future::yield_now().await;
            }
            Ok(())
        })
        .await
        }
    }
    let driver_startup_kind = Arc::clone(&startup_kind);
    let driver = async move {
        if adopted_state.is_some() {
            V1SessionClient {
                options,
                requests,
                cancelling,
                graceful_rx,
                ready,
                shared,
                startup_activity_ms,
                started_at,
                startup_kind: driver_startup_kind,
                meta_process,
                close_process,
                agent_key_for_meta,
                local_session_for_meta,
                workspace_for_meta,
                permissions,
                permission_consumer: responding_consumer,
                expected: permission_session,
                replay,
                adopted_state,
            }
            .connect_to(ByteStreams::new(stdin, stdout))
            .await
        } else {
            let v1_slot = Arc::new(Mutex::new(Some(V1SessionClient {
                options: options.clone(),
                requests: requests.clone(),
                cancelling: cancelling.clone(),
                graceful_rx: graceful_rx.clone(),
                ready: ready.clone(),
                shared: shared.clone(),
                startup_activity_ms: Arc::clone(&startup_activity_ms),
                started_at,
                startup_kind: Arc::clone(&driver_startup_kind),
                meta_process: Arc::clone(&meta_process),
                close_process: Arc::clone(&close_process),
                agent_key_for_meta: agent_key_for_meta.clone(),
                local_session_for_meta: local_session_for_meta.clone(),
                workspace_for_meta: workspace_for_meta.clone(),
                permissions: permissions.clone(),
                permission_consumer: responding_consumer.clone(),
                expected: Arc::clone(&permission_session),
                replay: Arc::clone(&replay),
                adopted_state: None,
            })));
            let v2_slot = Arc::new(Mutex::new(Some(crate::v2::driver::V2SessionClient {
                options,
                requests,
                cancelling,
                graceful_rx,
                ready,
                shared,
                startup_activity_ms,
                started_at,
                startup_kind: driver_startup_kind,
                meta_process,
                close_process,
                agent_key_for_meta,
                local_session_for_meta,
                workspace_for_meta,
                permissions,
                permission_consumer: responding_consumer,
                expected_session: permission_session,
                replay,
            })));
            let transport = crate::v2::OnceTransport::new(ByteStreams::new(stdin, stdout));
            Client
                .protocol_connector()
                .with_v1(move || {
                    v1_slot
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .take()
                        .expect("v1 ACP session client constructed once")
                })
                .with_v2(move || {
                    v2_slot
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .take()
                        .expect("v2 ACP session client constructed once")
                })
                .connect_to(move || transport.clone())
                .await
        }
    };
    let terminal_permissions = closing_permissions.clone();
    let terminal_events = closing_events.clone();
    let transport = futures_lite::future::race(
        async {
            Err(fatal
                .recv()
                .await
                .unwrap_or_else(|_| "ACP fatal signal closed".into()))
        },
        futures_lite::future::race(
            async { driver.await.map_err(|error| error.to_string()) },
            async {
                let _ = stopping.recv().await;
                closing_permissions.cancel_all(&closing_events);
                let _ = graceful_tx.try_send(());
                async_io::Timer::after(Duration::from_millis(650)).await;
                Ok(())
            },
        ),
    );
    let mut result = futures_lite::future::race(transport, async {
        let _ = futures_lite::io::copy(&mut stderr, &mut futures_lite::io::sink()).await;
        std::future::pending::<Result<(), String>>().await
    })
    .await;
    terminal_permissions.cancel_all(&terminal_events);
    // Dropping the transport closes its pipes. Wait the actual child, rather
    // than interpreting a finished SDK task as physical process completion.
    let mut process = process_slot
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .take()
        .expect("ACP process slot populated");
    match process.reap().await {
        Ok(status) => {
            *physical_exit.lock().unwrap_or_else(|e| e.into_inner()) = Some(status.code())
        }
        Err(error) => {
            *physical_exit.lock().unwrap_or_else(|e| e.into_inner()) = Some(None);
            result = Err(format!("ACP child wait failed: {error}"));
        }
    }
    if let Ok(error) = fatal.try_recv() {
        result = Err(error);
    }
    result = result.map_err(|error| {
        if error.len() > COALESCE_UPDATE_BYTES {
            let mut end = COALESCE_UPDATE_BYTES;
            while end > 0 && !error.is_char_boundary(end) {
                end -= 1;
            }
            format!("{}... [truncated]", &error[..end])
        } else {
            error
        }
    });
    if let Err(error) = &result {
        let kind = startup_kind
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .unwrap_or(StartupFailureKind::TransportClosed);
        let _ = startup.try_send(Err(StartupFailure {
            kind,
            message: error.clone(),
        }));
    }
    result
}

#[cfg(test)]
mod tests {
    use super::Cancellations;

    #[test]
    fn cancellation_waits_for_exact_publication_and_never_targets_the_next_turn() {
        let mut state = Cancellations::default();
        assert!(
            !state.request(7, 7),
            "cancel consumed before its prompt command"
        );
        assert!(!state.published(6, 7));
        assert!(
            state.published(7, 7),
            "publication releases the retained cancellation"
        );
        assert!(!state.request(7, 7), "duplicate cancellation is coalesced");
        assert!(!state.request(7, 0), "finished target is retired");
        assert!(
            !state.published(9, 9),
            "old cancellation cannot reach a new turn"
        );
        assert!(!state.request(7, 9));
        assert!(
            state.request(9, 9),
            "an already published turn cancels without waiting for a response"
        );
        assert!(!state.request(0, 0));
    }

    #[test]
    fn v1_http_mcp_servers_and_session_options_debug_redaction() {
        use super::{McpServer, SessionOptions, v1_http_mcp_servers};
        let server = morino_agent_protocol::BuiltinMcpServer {
            name: "morino".into(),
            url: "http://127.0.0.1:43210/mcp".into(),
            bearer_token: "super-secret-token".into(),
        };
        let encoded = v1_http_mcp_servers(&[server.clone()]);
        assert_eq!(encoded.len(), 1);
        match &encoded[0] {
            McpServer::Http(http) => {
                assert_eq!(http.name, "morino");
                assert_eq!(http.url, "http://127.0.0.1:43210/mcp");
                assert_eq!(http.headers.len(), 1);
                assert_eq!(http.headers[0].name, "Authorization");
                assert_eq!(http.headers[0].value, "Bearer super-secret-token");
            }
            other => panic!("expected Http MCP server, got {other:?}"),
        }

        let options = SessionOptions::new("/tmp").with_mcp_servers(vec![server]);
        let debug = format!("{options:?}");
        assert!(debug.contains("mcp_servers: 1"));
        assert!(!debug.contains("super-secret-token"));
    }
}
