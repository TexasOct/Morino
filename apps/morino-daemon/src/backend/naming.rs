//! Isolated asynchronous HostAgent session naming service.
//!
//! Runs one-shot naming prompts in bounded background blocking tasks using a
//! dedicated `AgentRegistry` without `SupervisorProcessHost`, so naming never
//! blocks prompt admission, worker pumps, session close/rename, or supervisor IPC.
use std::{
    fs,
    path::{Path, PathBuf},
    sync::{
        Arc, Condvar, Mutex,
        atomic::{AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};

use morino_agent_protocol::{
    AgentEvent, AgentLaunchRequest, AgentRegistration, AgentRegistry, Capability, ExtensionReply,
    ModelIdentity, PromptDelivery, RecordedSelection, SessionIntent, SessionOperation,
    intent::ExtensionAnswer,
};
use morino_domain::{
    SessionId,
    session::{
        SessionAutoNameProvenance,
        event::SessionEvent,
        message::{ContentBlock, MessageDelta, MessageRole},
        model::ThinkingLevel,
        permission::PermissionDecision,
    },
};
use morino_host::{SessionNamingReply, SessionNamingRequest, SessionNamingService};
use morino_store::persistence::sanitize_host_agent_title;
use morino_sync::PoisonExt;
use tokio::{runtime::Handle, sync::Semaphore};

use crate::backend::agents_config::{AgentsConfigStore, NamingTarget};

const DEFAULT_MAX_CONCURRENT_JOBS: usize = 2;
const DEFAULT_NAMING_TIMEOUT: Duration = Duration::from_secs(15);
const STOP_TIMEOUT: Duration = Duration::from_secs(2);
const POLL_SLICE: Duration = Duration::from_millis(25);
const CANCEL_CHECK_SLICE: Duration = Duration::from_millis(25);

/// Bounded, non-blocking HostAgent naming runner owned by the daemon.
pub(crate) struct NamingService {
    runtime: Handle,
    registry: Arc<AgentRegistry>,
    agents_config: Arc<AgentsConfigStore>,
    temp_root: PathBuf,
    semaphore: Arc<Semaphore>,
    timeout: Duration,
    next_job: AtomicU64,
}

impl NamingService {
    pub(crate) fn new(
        runtime: Handle,
        registry: Arc<AgentRegistry>,
        agents_config: Arc<AgentsConfigStore>,
        temp_root: PathBuf,
    ) -> Self {
        Self {
            runtime,
            registry,
            agents_config,
            temp_root,
            semaphore: Arc::new(Semaphore::new(DEFAULT_MAX_CONCURRENT_JOBS)),
            timeout: DEFAULT_NAMING_TIMEOUT,
            next_job: AtomicU64::new(1),
        }
    }

    #[cfg(test)]
    fn with_limits_for_test(
        runtime: Handle,
        registry: Arc<AgentRegistry>,
        agents_config: Arc<AgentsConfigStore>,
        temp_root: PathBuf,
        max_concurrent_jobs: usize,
        timeout: Duration,
    ) -> Self {
        Self {
            runtime,
            registry,
            agents_config,
            temp_root,
            semaphore: Arc::new(Semaphore::new(max_concurrent_jobs)),
            timeout,
            next_job: AtomicU64::new(1),
        }
    }
}

fn fallback_reply(fallback_name: String) -> SessionNamingReply {
    SessionNamingReply {
        name: fallback_name,
        provenance: SessionAutoNameProvenance::FirstUserText,
    }
}

impl SessionNamingService for NamingService {
    fn request(&self, request: SessionNamingRequest) {
        if request.cancel.load(Ordering::Acquire) {
            return;
        }
        let (agent, model, thinking) = match self
            .agents_config
            .resolve_naming_target(request.session_agent.as_deref())
        {
            NamingTarget::Disabled | NamingTarget::Unavailable => {
                (request.respond)(fallback_reply(request.fallback_name));
                return;
            }
            NamingTarget::Ready {
                agent,
                model,
                thinking,
            } => (agent, model, thinking),
        };
        let Ok(registration) = self
            .registry
            .registration(&morino_agent_protocol::AgentKey::new(&agent))
        else {
            (request.respond)(fallback_reply(request.fallback_name));
            return;
        };
        let job_id = self.next_job.fetch_add(1, Ordering::Relaxed);
        let semaphore = Arc::clone(&self.semaphore);
        let timeout = self.timeout;
        let temp_dir = self.temp_root.join(format!("job-{job_id}"));
        let runtime = self.runtime.clone();
        self.runtime.spawn(async move {
            let deadline = Instant::now() + timeout;
            let permit = loop {
                if request.cancel.load(Ordering::Acquire) {
                    return;
                }
                let now = Instant::now();
                if now >= deadline {
                    (request.respond)(fallback_reply(request.fallback_name));
                    return;
                }
                let sleep_for = (deadline - now).min(CANCEL_CHECK_SLICE);
                tokio::select! {
                    acquired = Arc::clone(&semaphore).acquire_owned() => {
                        match acquired {
                            Ok(permit) => break permit,
                            Err(_) => {
                                (request.respond)(fallback_reply(request.fallback_name));
                                return;
                            }
                        }
                    }
                    () = tokio::time::sleep(sleep_for) => {}
                }
            };
            if request.cancel.load(Ordering::Acquire) {
                drop(permit);
                return;
            }
            let _ = runtime.spawn_blocking(move || {
                let _permit = permit;
                run_isolated_host_naming(
                    job_id,
                    registration,
                    agent,
                    model,
                    thinking,
                    temp_dir,
                    deadline,
                    request,
                );
            });
        });
    }
}

struct TempDirGuard {
    path: PathBuf,
}

impl TempDirGuard {
    fn create(path: PathBuf) -> Result<Self, std::io::Error> {
        fs::create_dir_all(&path)?;
        Ok(Self { path })
    }

    fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for TempDirGuard {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

#[derive(Default)]
struct WakeSignal {
    state: Mutex<u64>,
    cv: Condvar,
}

impl WakeSignal {
    fn notify(&self) {
        let mut generation = self.state.lock_or_recover();
        *generation = generation.wrapping_add(1);
        drop(generation);
        self.cv.notify_all();
    }

    fn wait(&self, seen: &mut u64, timeout: Duration) {
        let generation = self.state.lock_or_recover();
        if *generation != *seen {
            *seen = *generation;
            return;
        }
        let (generation, _) = self
            .cv
            .wait_timeout(generation, timeout)
            .unwrap_or_else(|error| error.into_inner());
        *seen = *generation;
    }
}

fn resolve_selection(
    registration: &AgentRegistration,
    agent_id: &str,
    workspace_root: &Path,
    model: Option<String>,
    thinking: Option<String>,
) -> RecordedSelection {
    let model = model.map(|requested| {
        if let Some((provider, id)) = requested.split_once('/') {
            return ModelIdentity::new(provider, id);
        }
        if let Some(catalog_provider) = &registration.catalog {
            let catalog = catalog_provider
                .cached_model_catalog(workspace_root)
                .or_else(|| {
                    registration
                        .profile
                        .capabilities()
                        .supports(Capability::OfflineModelCatalog)
                        .then(|| catalog_provider.model_catalog(workspace_root).ok())
                        .flatten()
                });
            if let Some(found) = catalog.and_then(|catalog| {
                catalog
                    .models
                    .into_iter()
                    .find(|entry| entry.id == requested)
            }) {
                return found.identity();
            }
        }
        ModelIdentity::new(agent_id, requested)
    });
    let thinking = thinking.map(ThinkingLevel::from);
    RecordedSelection {
        model,
        thinking,
        options: Vec::new(),
        ..RecordedSelection::default()
    }
}

fn build_naming_prompt(prompt_text: &str) -> String {
    format!(
        "Generate a concise title for a conversation that starts with the user message below.\n\
Rules:\n\
- Reply with ONLY the title text.\n\
- Use the same language as the user message.\n\
- Keep it under 24 characters (or 6 words).\n\
- No quotes, no markdown, no code fences, no explanation.\n\
- Do not call any tools.\n\n\
User message:\n{prompt_text}"
    )
}

fn collect_delta_text(delta: &MessageDelta, out: &mut String) {
    match delta {
        MessageDelta::Text { delta, .. } => out.push_str(delta),
        MessageDelta::Batch(deltas) => {
            for item in deltas {
                collect_delta_text(item, out);
            }
        }
        _ => {}
    }
}

#[allow(clippy::too_many_arguments)]
fn run_isolated_host_naming(
    job_id: u64,
    registration: AgentRegistration,
    agent_id: String,
    model: Option<String>,
    thinking: Option<String>,
    temp_dir: PathBuf,
    deadline: Instant,
    request: SessionNamingRequest,
) {
    if request.cancel.load(Ordering::Acquire) {
        return;
    }
    let Ok(temp_guard) = TempDirGuard::create(temp_dir) else {
        (request.respond)(fallback_reply(request.fallback_name));
        return;
    };
    let selection = resolve_selection(
        &registration,
        &agent_id,
        &request.workspace_root,
        model,
        thinking,
    );
    let mut host = registration.factory.host();
    let wake = Arc::new(WakeSignal::default());
    let wake_handle = Arc::clone(&wake);
    host.set_event_ready_wake(Some(Arc::new(move || wake_handle.notify())));

    let internal_id = SessionId::new(format!("__morino_naming_{job_id}"));
    let launch = AgentLaunchRequest {
        session: internal_id.clone(),
        workspace: request.workspace_root,
        storage_root: Some(temp_guard.path().to_path_buf()),
        resume: None,
        fresh_membership_epoch: None,
        selection,
        mcp_servers: Vec::new(),
    };
    if host.start(launch).is_err() {
        (request.respond)(fallback_reply(request.fallback_name));
        return;
    }
    if request.cancel.load(Ordering::Acquire) {
        let _ = host.stop(&internal_id, STOP_TIMEOUT);
        return;
    }
    let prompt_intent = SessionIntent::Prompt {
        text: build_naming_prompt(&request.prompt_text),
        images: Vec::new(),
        delivery: PromptDelivery::Now,
    };
    if host.send(&internal_id, prompt_intent).is_err() {
        (request.respond)(fallback_reply(request.fallback_name));
        let _ = host.stop(&internal_id, STOP_TIMEOUT);
        return;
    }

    let mut streamed_text = String::new();
    let mut final_text = String::new();
    let mut failed = false;
    let mut seen = 0_u64;
    let mut respond = Some(request.respond);

    'poll: loop {
        if request.cancel.load(Ordering::Acquire) {
            let _ = host.stop(&internal_id, STOP_TIMEOUT);
            return;
        }
        let mut finished = false;
        for envelope in host.poll() {
            match envelope.kind {
                AgentEvent::PermissionRequested(perm) => {
                    let _ = host.send(
                        &internal_id,
                        SessionIntent::DecidePermission {
                            request: perm.id,
                            decision: PermissionDecision::Cancel,
                        },
                    );
                    failed = true;
                    finished = true;
                    break;
                }
                AgentEvent::Session(SessionEvent::ExtensionRequest(ext)) => {
                    let _ = host.extension_response_typed(
                        &internal_id,
                        ExtensionReply {
                            id: ext.id,
                            answer: ExtensionAnswer::Cancelled,
                        },
                    );
                    failed = true;
                    finished = true;
                    break;
                }
                AgentEvent::Session(SessionEvent::MessageUpdate { delta }) => {
                    collect_delta_text(&delta, &mut streamed_text);
                }
                AgentEvent::Session(SessionEvent::MessageEnd { message })
                    if message.role == MessageRole::Assistant =>
                {
                    let mut text = String::new();
                    for block in &message.blocks {
                        if let ContentBlock::Text(part) = block {
                            text.push_str(part);
                        }
                    }
                    if !text.trim().is_empty() {
                        final_text = text;
                    }
                }
                AgentEvent::Response(response)
                    if response.command == Some(SessionOperation::Prompt) && !response.success =>
                {
                    failed = true;
                    finished = true;
                    break;
                }
                AgentEvent::Session(
                    SessionEvent::AgentSettled | SessionEvent::AgentEnd { will_retry: false },
                )
                | AgentEvent::Exited { .. } => {
                    finished = true;
                    break;
                }
                _ => {}
            }
        }
        if finished {
            break 'poll;
        }
        let now = Instant::now();
        if now >= deadline {
            if let Some(respond) = respond.take() {
                respond(fallback_reply(request.fallback_name));
            }
            let _ = host.stop(&internal_id, STOP_TIMEOUT);
            return;
        }
        let wait = (deadline - now).min(POLL_SLICE);
        wake.wait(&mut seen, wait);
    }

    if request.cancel.load(Ordering::Acquire) {
        let _ = host.stop(&internal_id, STOP_TIMEOUT);
        return;
    }

    let reply = if failed {
        fallback_reply(request.fallback_name)
    } else {
        let candidate_text = if final_text.trim().is_empty() {
            streamed_text.as_str()
        } else {
            final_text.as_str()
        };
        match sanitize_host_agent_title(candidate_text) {
            Some(name) => SessionNamingReply {
                name,
                provenance: SessionAutoNameProvenance::HostAgent,
            },
            None => fallback_reply(request.fallback_name),
        }
    };
    if let Some(respond) = respond.take() {
        respond(reply);
    }
    let _ = host.stop(&internal_id, STOP_TIMEOUT);
}

#[cfg(test)]
mod tests {
    use std::sync::{atomic::AtomicBool, mpsc};

    use morino_agent_protocol::{
        AgentAvailability, AgentCapabilities, AgentCommandError, AgentEnvelope, AgentFactory,
        AgentIdentity, AgentKey, AgentObservation, AgentProfile, AgentRuntimeHost, AgentStartError,
        AgentStartResult, AgentStatus, AgentStopOutcome, AgentVersion, AgentWake,
        NativeSessionIdentity, NativeSessionRef, Receipt,
    };
    use morino_api::{BackendId, SessionKey, WorkspaceKey};
    use morino_domain::{
        session::{
            message::NormalizedMessage,
            permission::{PermissionOption, PermissionOptionKind, PermissionRequest},
        },
        workspace::WorkspaceId,
    };
    use morino_wire::host_agents::WireNamingSource;
    use serde_json::json;

    use super::*;

    struct FakeProfile;
    impl AgentProfile for FakeProfile {
        fn identity(&self) -> AgentIdentity {
            AgentIdentity {
                key: AgentKey::new("claude"),
                display_name: "Fake Claude".into(),
                version: AgentVersion::default(),
            }
        }

        fn capabilities(&self) -> AgentCapabilities {
            AgentCapabilities::none()
        }

        fn availability(&self) -> AgentAvailability {
            AgentAvailability::Ready
        }
    }

    #[derive(Clone)]
    enum FakeBehavior {
        Reply(String),
        StreamReply(String),
        RequestPermission,
        Hang,
    }

    #[derive(Default)]
    struct FakeTrace {
        host_builds: usize,
        stop_calls: usize,
        decisions: Vec<PermissionDecision>,
        storage_roots: Vec<PathBuf>,
    }

    struct FakeFactory {
        behavior: FakeBehavior,
        trace: Arc<Mutex<FakeTrace>>,
        started_tx: Option<mpsc::Sender<()>>,
        release_rx: Option<Arc<Mutex<mpsc::Receiver<()>>>>,
    }

    impl AgentFactory for FakeFactory {
        fn host(&self) -> Box<dyn AgentRuntimeHost> {
            self.trace.lock_or_recover().host_builds += 1;
            Box::new(FakeHost {
                behavior: self.behavior.clone(),
                trace: Arc::clone(&self.trace),
                started_tx: self.started_tx.clone(),
                release_rx: self.release_rx.clone(),
                wake: None,
                queue: Vec::new(),
                running: false,
            })
        }
    }

    struct FakeHost {
        behavior: FakeBehavior,
        trace: Arc<Mutex<FakeTrace>>,
        started_tx: Option<mpsc::Sender<()>>,
        release_rx: Option<Arc<Mutex<mpsc::Receiver<()>>>>,
        wake: Option<AgentWake>,
        queue: Vec<AgentEnvelope>,
        running: bool,
    }

    impl AgentRuntimeHost for FakeHost {
        fn set_event_ready_wake(&mut self, wake: Option<AgentWake>) {
            self.wake = wake;
        }

        fn status(&self, _session_id: &SessionId) -> AgentStatus {
            if self.running {
                AgentStatus::Running { generation: 1 }
            } else {
                AgentStatus::NotRunning
            }
        }

        fn start(
            &mut self,
            request: AgentLaunchRequest,
        ) -> Result<AgentStartResult, AgentStartError> {
            let root = request.storage_root.clone().expect("isolated storage root");
            self.trace.lock_or_recover().storage_roots.push(root);
            self.running = true;
            if let Some(tx) = &self.started_tx {
                let _ = tx.send(());
            }
            Ok(AgentStartResult::new(
                1,
                NativeSessionIdentity::new(
                    request.session,
                    NativeSessionRef::Opaque {
                        namespace: "fake".into(),
                        value: "1".into(),
                    },
                ),
            ))
        }

        fn send(
            &mut self,
            session_id: &SessionId,
            command: SessionIntent,
        ) -> Result<Receipt, AgentCommandError> {
            match command {
                SessionIntent::Prompt { .. } => {
                    match &self.behavior {
                        FakeBehavior::Reply(text) => {
                            let msg = NormalizedMessage::new(
                                MessageRole::Assistant,
                                vec![ContentBlock::Text(text.clone())],
                                json!({"role": "assistant"}),
                            );
                            self.queue.push(AgentEnvelope {
                                session_id: session_id.clone(),
                                generation: 1,
                                observation: AgentObservation::synthetic(),
                                kind: AgentEvent::Session(SessionEvent::MessageEnd {
                                    message: msg,
                                }),
                            });
                            self.queue.push(AgentEnvelope {
                                session_id: session_id.clone(),
                                generation: 1,
                                observation: AgentObservation::synthetic(),
                                kind: AgentEvent::Session(SessionEvent::AgentSettled),
                            });
                        }
                        FakeBehavior::StreamReply(text) => {
                            self.queue.push(AgentEnvelope {
                                session_id: session_id.clone(),
                                generation: 1,
                                observation: AgentObservation::synthetic(),
                                kind: AgentEvent::Session(SessionEvent::MessageUpdate {
                                    delta: MessageDelta::Text {
                                        index: 0,
                                        delta: text.clone(),
                                    },
                                }),
                            });
                            self.queue.push(AgentEnvelope {
                                session_id: session_id.clone(),
                                generation: 1,
                                observation: AgentObservation::synthetic(),
                                kind: AgentEvent::Session(SessionEvent::AgentEnd {
                                    will_retry: false,
                                }),
                            });
                        }
                        FakeBehavior::RequestPermission => {
                            self.queue.push(AgentEnvelope {
                                session_id: session_id.clone(),
                                generation: 1,
                                observation: AgentObservation::synthetic(),
                                kind: AgentEvent::PermissionRequested(PermissionRequest::new(
                                    "perm-1".into(),
                                    "bash".into(),
                                    "Run command".into(),
                                    vec![PermissionOption::new(
                                        "allow".into(),
                                        "Allow".into(),
                                        PermissionOptionKind::AllowOnce,
                                    )],
                                )),
                            });
                        }
                        FakeBehavior::Hang => {}
                    }
                    if let Some(wake) = &self.wake {
                        wake();
                    }
                    Ok(Receipt::new("rcpt-1"))
                }
                SessionIntent::DecidePermission { decision, .. } => {
                    self.trace.lock_or_recover().decisions.push(decision);
                    Ok(Receipt::new("rcpt-perm"))
                }
                _ => Ok(Receipt::new("rcpt-other")),
            }
        }

        fn extension_response_typed(
            &mut self,
            _session_id: &SessionId,
            _response: ExtensionReply,
        ) -> Result<(), AgentCommandError> {
            Ok(())
        }

        fn stop(&mut self, session_id: &SessionId, _timeout: Duration) -> AgentStopOutcome {
            self.running = false;
            self.trace.lock_or_recover().stop_calls += 1;
            if let Some(rx) = &self.release_rx {
                let _ = rx.lock_or_recover().recv_timeout(Duration::from_secs(2));
            }
            AgentStopOutcome::NotRunning {
                session_id: session_id.clone(),
            }
        }

        fn poll(&mut self) -> Vec<AgentEnvelope> {
            std::mem::take(&mut self.queue)
        }
    }

    fn make_service(
        behavior: FakeBehavior,
        max_concurrent_jobs: usize,
        timeout: Duration,
        started_tx: Option<mpsc::Sender<()>>,
        release_rx: Option<Arc<Mutex<mpsc::Receiver<()>>>>,
    ) -> (
        tokio::runtime::Runtime,
        tempfile::TempDir,
        Arc<AgentsConfigStore>,
        Arc<Mutex<FakeTrace>>,
        NamingService,
    ) {
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_time()
            .build()
            .unwrap();
        let dir = tempfile::tempdir().unwrap();
        let trace = Arc::new(Mutex::new(FakeTrace::default()));
        let mut registry = AgentRegistry::new();
        registry
            .register(AgentRegistration::new(
                Arc::new(FakeProfile),
                Arc::new(FakeFactory {
                    behavior,
                    trace: Arc::clone(&trace),
                    started_tx,
                    release_rx,
                }),
            ))
            .unwrap();
        let config = Arc::new(AgentsConfigStore::in_memory());
        let service = NamingService::with_limits_for_test(
            rt.handle().clone(),
            Arc::new(registry),
            Arc::clone(&config),
            dir.path().join("naming-tmp"),
            max_concurrent_jobs,
            timeout,
        );
        (rt, dir, config, trace, service)
    }

    fn make_request(
        workspace_root: PathBuf,
        fallback_name: &str,
    ) -> (
        SessionNamingRequest,
        Arc<AtomicBool>,
        mpsc::Receiver<SessionNamingReply>,
    ) {
        let (tx, rx) = mpsc::channel();
        let cancel = Arc::new(AtomicBool::new(false));
        let req = SessionNamingRequest {
            session: SessionKey {
                workspace: WorkspaceKey {
                    backend: BackendId::parse("local").unwrap(),
                    workspace: WorkspaceId::new(),
                },
                session: SessionId::new("sess-1"),
            },
            session_agent: Some("claude".into()),
            workspace_root,
            prompt_text: "Help me refactor the parser".into(),
            fallback_name: fallback_name.into(),
            cancel: Arc::clone(&cancel),
            respond: Box::new(move |reply| {
                let _ = tx.send(reply);
            }),
        };
        (req, cancel, rx)
    }

    #[test]
    fn valid_and_fenced_replies_settle_as_host_agent_and_clean_temp_dir() {
        let (_rt, dir, _config, trace, service) = make_service(
            FakeBehavior::Reply("```text\n\"Refactor Parser\"\n```".into()),
            2,
            Duration::from_secs(2),
            None,
            None,
        );
        let (req, _cancel, rx) = make_request(dir.path().to_path_buf(), "Fallback");
        service.request(req);
        let reply = rx.recv_timeout(Duration::from_secs(2)).unwrap();
        assert_eq!(reply.name, "Refactor Parser");
        assert_eq!(reply.provenance, SessionAutoNameProvenance::HostAgent);
        std::thread::sleep(Duration::from_millis(50));
        let roots = trace.lock_or_recover().storage_roots.clone();
        assert_eq!(roots.len(), 1);
        assert!(!roots[0].exists());
        assert_eq!(trace.lock_or_recover().stop_calls, 1);
    }

    #[test]
    fn invalid_output_and_stream_reply_behave_correctly() {
        let (_rt, dir, _config, _trace, service) = make_service(
            FakeBehavior::StreamReply("a".repeat(40)),
            2,
            Duration::from_secs(2),
            None,
            None,
        );
        let (req, _cancel, rx) = make_request(dir.path().to_path_buf(), "Fallback Title");
        service.request(req);
        let reply = rx.recv_timeout(Duration::from_secs(2)).unwrap();
        assert_eq!(reply.name, "Fallback Title");
        assert_eq!(reply.provenance, SessionAutoNameProvenance::FirstUserText);
    }

    #[test]
    fn permission_request_fails_closed_and_falls_back() {
        let (_rt, dir, _config, trace, service) = make_service(
            FakeBehavior::RequestPermission,
            2,
            Duration::from_secs(2),
            None,
            None,
        );
        let (req, _cancel, rx) = make_request(dir.path().to_path_buf(), "Safe Fallback");
        service.request(req);
        let reply = rx.recv_timeout(Duration::from_secs(2)).unwrap();
        assert_eq!(reply.name, "Safe Fallback");
        assert_eq!(reply.provenance, SessionAutoNameProvenance::FirstUserText);
        assert_eq!(
            trace.lock_or_recover().decisions,
            vec![PermissionDecision::Cancel]
        );
    }

    #[test]
    fn timeout_falls_back_immediately_and_stops_child() {
        let (_rt, dir, _config, trace, service) = make_service(
            FakeBehavior::Hang,
            2,
            Duration::from_millis(120),
            None,
            None,
        );
        let (req, _cancel, rx) = make_request(dir.path().to_path_buf(), "Timeout Fallback");
        service.request(req);
        let reply = rx.recv_timeout(Duration::from_secs(2)).unwrap();
        assert_eq!(reply.name, "Timeout Fallback");
        assert_eq!(reply.provenance, SessionAutoNameProvenance::FirstUserText);
        std::thread::sleep(Duration::from_millis(60));
        assert_eq!(trace.lock_or_recover().stop_calls, 1);
    }

    #[test]
    fn mid_flight_cancel_stops_child_without_replying() {
        let (started_tx, started_rx) = mpsc::channel();
        let (_rt, dir, _config, trace, service) = make_service(
            FakeBehavior::Hang,
            2,
            Duration::from_secs(5),
            Some(started_tx),
            None,
        );
        let (req, cancel, rx) = make_request(dir.path().to_path_buf(), "Cancelled");
        service.request(req);
        started_rx.recv_timeout(Duration::from_secs(2)).unwrap();
        cancel.store(true, Ordering::Release);
        assert!(rx.recv_timeout(Duration::from_millis(250)).is_err());
        assert_eq!(trace.lock_or_recover().stop_calls, 1);
    }

    #[test]
    fn concurrency_bound_never_blocks_request_submission() {
        let (started_tx, started_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel();
        let (_rt, dir, _config, trace, service) = make_service(
            FakeBehavior::Hang,
            2,
            Duration::from_millis(120),
            Some(started_tx),
            Some(Arc::new(Mutex::new(release_rx))),
        );
        let (r1, _c1, rx1) = make_request(dir.path().to_path_buf(), "F1");
        let (r2, _c2, rx2) = make_request(dir.path().to_path_buf(), "F2");
        let (r3, _c3, rx3) = make_request(dir.path().to_path_buf(), "F3");
        let submit_start = Instant::now();
        service.request(r1);
        service.request(r2);
        service.request(r3);
        assert!(submit_start.elapsed() < Duration::from_millis(50));
        started_rx.recv_timeout(Duration::from_secs(2)).unwrap();
        started_rx.recv_timeout(Duration::from_secs(2)).unwrap();
        assert_eq!(trace.lock_or_recover().host_builds, 2);
        // Third job falls back on timeout without blocking caller or spawning a 3rd host.
        assert_eq!(
            rx3.recv_timeout(Duration::from_secs(2)).unwrap().provenance,
            SessionAutoNameProvenance::FirstUserText
        );
        assert_eq!(
            rx1.recv_timeout(Duration::from_secs(2)).unwrap().provenance,
            SessionAutoNameProvenance::FirstUserText
        );
        assert_eq!(
            rx2.recv_timeout(Duration::from_secs(2)).unwrap().provenance,
            SessionAutoNameProvenance::FirstUserText
        );
        assert_eq!(trace.lock_or_recover().host_builds, 2);
        drop(release_tx);
    }

    #[test]
    fn disabled_or_unavailable_config_falls_back_without_starting_host() {
        let (_rt, dir, config, trace, service) = make_service(
            FakeBehavior::Reply("Should not run".into()),
            2,
            Duration::from_secs(2),
            None,
            None,
        );
        config
            .update_naming(false, WireNamingSource::SessionAgent)
            .unwrap();
        let (req, _cancel, rx) = make_request(dir.path().to_path_buf(), "Disabled Fallback");
        service.request(req);
        let reply = rx.recv_timeout(Duration::from_millis(100)).unwrap();
        assert_eq!(reply.name, "Disabled Fallback");
        assert_eq!(reply.provenance, SessionAutoNameProvenance::FirstUserText);
        assert_eq!(trace.lock_or_recover().host_builds, 0);
    }
}
