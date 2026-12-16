//! Headless integration tests for the composed [`LocalBackend`].
//!
//! These drive the real production composition: a [`RuntimeService`] over a
//! deterministic runtime adapter (so no Pi process is spawned), the real
//! contained [`FileServiceAdapter`] and the durable [`WorkspaceRegistryAdapter`]
//! built over an isolated metadata store, and the production [`EventHub`]. The
//! assertions cover the API contracts the desktop will rely on: bounded
//! admission, nonblocking completion, cancellation phases, atomic
//! snapshot+subscription bootstrap, scoped identity and retained outcomes.

use std::{
    collections::{HashMap, VecDeque},
    fs,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::Duration,
};

use octarium_agent_protocol::RecordedSelection;
use octarium_api::{
    Backend, ErrorCode, QueryResult,
    commands::Command,
    identity::{BackendId, WorkspaceKey},
    queries::Query,
    requests::{Cancellation, RequestPoll},
};
use octarium_domain::workspace::{WorkspaceDefinition, WorkspaceFileId, WorkspaceId};
use tempfile::tempdir;

use super::{LocalBackend, LocalBackendConfig, LocalBackendWorker};
use crate::REQUEST_CAPACITY;
use crate::domain::SessionId;
use crate::files::FileServiceAdapter;
use crate::files::WorkspaceService;
use crate::persistence::DraftStore;
use crate::persistence::UiMetadataStore;
use crate::pi::process::RuntimeEvent;
use crate::runtime::EventReadyWake;
use crate::runtime::RuntimeCommandError;
use crate::runtime::RuntimeStatus;
use crate::runtime::RuntimeStopOutcome;
use crate::sessions::service::RuntimeService;
use crate::sessions::service::WorkerJob;
use crate::sessions::service::WorkerSpawner;
use crate::workspaces::WorkspaceRegistryAdapter;
use octarium_agent_protocol::AgentRuntimeHost as RuntimeAdapter;

type JobQueue = Arc<Mutex<VecDeque<WorkerJob>>>;

fn exact_preparation(h: &mut Harness) -> octarium_api::commands::ReleasePreparation {
    let request = h
        .backend
        .command(Command::PrepareWorkspaceRelease {
            workspace: h.workspace.clone(),
        })
        .unwrap();
    h.worker.inner.run_once();
    let RequestPoll::Ready(Ok(octarium_api::CommandResult::Prepared(preparation))) =
        request.try_poll().unwrap()
    else {
        panic!("workspace preparation");
    };
    preparation
}

fn exact_approve(h: &mut Harness, preparation: &octarium_api::commands::ReleasePreparation) {
    let request = h
        .backend
        .command(Command::ApproveWorkspaceRelease {
            token: preparation.token.clone(),
            leases: preparation.leases.clone(),
        })
        .unwrap();
    h.worker.inner.run_once();
    assert!(matches!(
        request.try_poll().unwrap(),
        RequestPoll::Ready(Ok(_))
    ));
}

fn exact_progress(
    h: &mut Harness,
    token: &octarium_api::identity::PreparationToken,
) -> octarium_api::snapshots::ReleaseProgress {
    let request = h
        .backend
        .query(Query::WorkspaceReleaseProgress {
            token: token.clone(),
        })
        .unwrap();
    h.worker.inner.run_once();
    let RequestPoll::Ready(Ok(octarium_api::QueryResult::ReleaseProgress(progress))) =
        request.try_poll().unwrap()
    else {
        panic!("retained release progress");
    };
    progress
}

mod accepted_naming;
mod agent_creation;
mod attached_initialization;
mod backend_operations;
mod catalog_history;
mod close_ownership;
mod cold_history;
mod controller_settings;
mod editor_observation;
mod exact_release;
mod exit_window;
mod extension_operations;
mod extension_resolution;
mod first_prompt;
mod history_pages;
mod history_preview;
mod host_retirement;
mod image_queue;
mod initialization;
mod inspection;
mod lifecycle_admission;
mod logging;
mod native_commands;
mod opening_lifecycle;
mod permissions;
mod preparation;
mod preparation_admission;
mod presentation;
mod projection_history;
mod prompt_ownership;
mod prompt_turn_reliability;
mod provisioning;
mod queue_control;
mod queue_items;
mod reading;
mod rename;
use rename::rename_command;
mod rename_activity;
mod request_producer;
mod runtime_intent;
mod saved_history;
mod session_recovery;
mod snapshot_projection;
mod source_opening;
mod stability_stress;
mod startup_projection;
mod workspace_prepare;

fn image_a_payload(data: &str) -> octarium_domain::session::PromptImage {
    octarium_domain::session::PromptImage {
        mime_type: "image/png".into(),
        data: data.into(),
        display_name: Some("test.png".into()),
    }
}

fn queue_receipt(
    handle: &octarium_api::RequestHandle<octarium_api::CommandResult>,
) -> octarium_api::QueueControlReceipt {
    let RequestPoll::Ready(Ok(octarium_api::CommandResult::QueueControlled(receipt))) =
        handle.try_poll().unwrap()
    else {
        panic!("terminal queue receipt");
    };
    receipt
}

fn queue_text() -> serde_json::Value {
    serde_json::json!({"steering":["", "  \t\n", 42, "後で 🦀", null, "end"],"followUp":[false,"é\n",{},""]})
}

fn admit_test_prompt(
    h: &mut Harness,
    key: &octarium_api::identity::SessionKey,
    text: &str,
) -> octarium_api::RequestHandle<octarium_api::CommandResult> {
    let handle = h
        .backend
        .command(Command::Prompt {
            session: key.clone(),
            text: text.into(),
            mode: octarium_api::commands::PromptMode::Prompt,
        })
        .unwrap();
    h.worker.inner.run_once();
    handle
}

fn prompt_outcome(
    h: &mut Harness,
    request: &octarium_api::identity::RequestId,
) -> octarium_api::requests::RetainedOutcome {
    let query = h
        .backend
        .query(Query::RequestOutcome {
            request: request.clone(),
        })
        .unwrap();
    h.worker.inner.run_once();
    let RequestPoll::Ready(Ok(octarium_api::QueryResult::RequestOutcome(outcome))) =
        query.try_poll().unwrap()
    else {
        panic!("retained prompt outcome");
    };
    outcome
}

fn delivered_test_prompt(
    handle: &octarium_api::RequestHandle<octarium_api::CommandResult>,
) -> octarium_api::commands::DeliveryReceipt {
    let RequestPoll::Ready(Ok(octarium_api::CommandResult::Delivered(receipt))) =
        handle.try_poll().unwrap()
    else {
        panic!("actual accepted delivery");
    };
    assert_eq!(&receipt.request, handle.id());
    assert!(receipt.lease.generation > 0);
    assert!(receipt.prompt_version.is_some_and(|version| version > 0));
    receipt
}

fn local_catalog(default: &str) -> octarium_agent_protocol::ModelCatalog {
    serde_json::from_value(serde_json::json!({
        "models":[{"provider":"p","id":"a","name":"A","reasoning":true},{"provider":"p","id":"b","name":"B","reasoning":false}],
        "capabilities":[
            {"model":{"provider":"p","modelId":"a"},"levels":["low","high"],"defaultThinking":"high","continuationThinking":"low","isVirtual":false},
            {"model":{"provider":"p","modelId":"b"},"levels":["off"],"defaultThinking":"off","continuationThinking":"off","isVirtual":false}
        ],
        "default":{"model":{"provider":"p","modelId":default},"thinking":if default == "a" {"high"} else {"off"}}
    })).unwrap()
}

#[derive(Default)]
struct RuntimeTrace {
    native_file: Option<PathBuf>,
    start_calls: usize,
    fresh_epochs: Vec<Option<u64>>,
    starts: Vec<(
        SessionId,
        PathBuf,
        PathBuf,
        Option<PathBuf>,
        RecordedSelection,
    )>,
    commands: Vec<(SessionId, String, serde_json::Value)>,
    extension_responses: Vec<(SessionId, crate::pi::protocol::ExtensionUiResponse)>,
    events: Vec<RuntimeEvent>,
    neutral_events: Vec<octarium_agent_protocol::AgentEnvelope>,
    poll_barrier: Option<(std::sync::mpsc::Sender<()>, std::sync::mpsc::Receiver<()>)>,
    host_managed_queue: bool,
    refuse_dispatch_hold: bool,
    fail_after_history_invalid_command: bool,
    dispatch_holds: Arc<std::sync::atomic::AtomicUsize>,
}

/// A deterministic empty offline catalog for the harness's settings reads.
fn read_test_offline_settings() -> octarium_agent_protocol::ModelCatalog {
    octarium_agent_protocol::ModelCatalog {
        models: Vec::new(),
        capabilities: Vec::new(),
        default: octarium_agent_protocol::ModelDefaults {
            model: None,
            thinking: None,
        },
        session_options: Vec::new(),
    }
}

/// Deterministic runtime that records starts/stops and returns canned results.
#[derive(Default)]
struct FakeRuntime {
    running: HashMap<SessionId, u64>,
    next_generation: u64,
    start_calls: usize,
    stop_calls: Vec<(SessionId, u64)>,
    send_error: Option<RuntimeCommandError>,
    start_error: Option<String>,
    start_error_reason: Option<&'static str>,
    stop_outcomes: HashMap<SessionId, RuntimeStopOutcome>,
    event_ready_wake: Option<EventReadyWake>,
    trace: Arc<Mutex<RuntimeTrace>>,
    extension_status_delay: Duration,
    subagents_unavailable: bool,
    negotiated_recovery: Option<octarium_agent_protocol::SessionRecoverySupport>,
}

impl octarium_agent_protocol::QueueCustody for FakeRuntime {
    fn dispatch_policy(
        &mut self,
        _: &SessionId,
        _: u64,
    ) -> octarium_agent_protocol::QueueDispatchPolicy {
        if self.trace.lock().unwrap().host_managed_queue {
            octarium_agent_protocol::QueueDispatchPolicy::HostManaged
        } else {
            octarium_agent_protocol::QueueDispatchPolicy::Remote
        }
    }
    fn hold_dispatch(
        &mut self,
        id: &SessionId,
        generation: u64,
    ) -> Option<octarium_agent_protocol::QueueDispatchHold> {
        use std::sync::atomic::Ordering;
        let trace = self.trace.lock().unwrap();
        if trace.refuse_dispatch_hold || self.running.get(id) != Some(&generation) {
            return None;
        }
        let held = trace.dispatch_holds.clone();
        held.fetch_add(1, Ordering::SeqCst);
        Some(octarium_agent_protocol::QueueDispatchHold::new(move || {
            held.fetch_sub(1, Ordering::SeqCst);
        }))
    }
    fn replay(
        &mut self,
        id: &SessionId,
        generation: u64,
        _: &octarium_agent_protocol::Receipt,
        intent: octarium_agent_protocol::SessionIntent,
    ) -> Result<octarium_agent_protocol::Receipt, RuntimeCommandError> {
        if self.running.get(id) != Some(&generation) {
            return Err(RuntimeCommandError::NotRunning {
                session_id: id.clone(),
            });
        }
        RuntimeAdapter::send(self, id, intent)
    }
    fn reserve(&mut self, id: &SessionId, generation: u64) -> bool {
        // This fixture's trace.events survives stop/replacement and poll takes
        // every original frame without generation filtering. No join/drain
        // proof is provided; the conservative false barrier remains in force.
        self.running.get(id) == Some(&generation)
    }
    fn drained(&mut self, _: &SessionId, _: u64) -> bool {
        false // This fixture supplies no physical producer join/drain proof.
    }
    fn release(&mut self, _: &SessionId, _: u64) {}
}

impl RuntimeAdapter for FakeRuntime {
    fn take_history_response(
        &mut self,
        session: &SessionId,
        generation: u64,
        request: &str,
    ) -> Option<crate::runtime::RuntimeEvent> {
        use octarium_agent_protocol::{AgentEvent, SessionOperation};
        if self.running.get(session) != Some(&generation) {
            return None;
        }
        let mut trace = self.trace.lock().unwrap();
        let first = trace
            .neutral_events
            .iter()
            .position(|event| event.session_id == *session)?;
        let event = &trace.neutral_events[first];
        (event.generation == generation
            && matches!(&event.kind, AgentEvent::Response(response)
            if response.command == Some(SessionOperation::ReadHistory)
            && response.id.as_deref() == Some(request)))
        .then(|| trace.neutral_events.remove(first))
    }

    fn subagents(&mut self) -> Option<&mut dyn octarium_agent_protocol::SubagentObserver> {
        if self.subagents_unavailable {
            None
        } else {
            Some(self)
        }
    }
    fn queue_custody(&mut self) -> Option<&mut dyn octarium_agent_protocol::QueueCustody> {
        Some(self)
    }
    fn set_event_ready_wake(&mut self, wake: Option<EventReadyWake>) {
        self.event_ready_wake = wake;
    }

    fn has_pending_exit(&self, session_id: &SessionId, generation: u64) -> bool {
        self.trace.lock().unwrap().events.iter().any(|event| {
            event.session_id == *session_id
                && event.generation == generation
                && matches!(
                    event.kind,
                    crate::pi::process::RuntimeEventKind::Exited { .. }
                )
        })
    }

    fn status(&self, session_id: &SessionId) -> RuntimeStatus {
        if !self.extension_status_delay.is_zero() {
            std::thread::sleep(self.extension_status_delay);
        }
        match self.running.get(session_id) {
            Some(generation) => RuntimeStatus::Running {
                generation: *generation,
            },
            None => RuntimeStatus::NotRunning,
        }
    }

    fn start(
        &mut self,
        request: octarium_agent_protocol::AgentLaunchRequest,
    ) -> Result<octarium_agent_protocol::AgentStartResult, octarium_agent_protocol::AgentStartError>
    {
        let mut native = crate::test_support::native_identity(&request);
        if let Some(path) = &self.trace.lock().unwrap().native_file {
            native.locator = octarium_agent_protocol::NativeSessionRef::file(path);
        }
        let session_id = request.session;
        let workspace = request.workspace.as_path();
        let session_root = request
            .storage_root
            .as_deref()
            .expect("fixture storage authority");
        let session_file = request
            .resume
            .as_ref()
            .and_then(octarium_agent_protocol::NativeSessionRef::as_file);
        let selection = &request.selection;
        (|| -> anyhow::Result<u64> {
            self.start_calls += 1;
            self.trace.lock().unwrap().start_calls += 1;
            self.trace
                .lock()
                .unwrap()
                .fresh_epochs
                .push(request.fresh_membership_epoch);
            self.trace.lock().unwrap().starts.push((
                session_id.clone(),
                workspace.into(),
                session_root.into(),
                session_file.map(PathBuf::from),
                selection.clone(),
            ));
            if let Some(error) = &self.start_error {
                return Err(anyhow::anyhow!(error.clone()));
            }
            self.next_generation += 1;
            self.running.insert(session_id, self.next_generation);
            Ok(self.next_generation)
        })()
        .map(|generation| {
            let result = octarium_agent_protocol::AgentStartResult::new(generation, native);
            match self.negotiated_recovery {
                Some(support) => result.with_negotiated_recovery(support),
                None => result,
            }
        })
        .map_err(
            |error| octarium_agent_protocol::AgentStartError::Transport {
                detail: error.to_string(),
                phase: "unknown",
                reason: self.start_error_reason.unwrap_or("unknown"),
            },
        )
    }

    fn send(
        &mut self,
        session_id: &SessionId,
        command: octarium_agent_protocol::SessionIntent,
    ) -> Result<octarium_agent_protocol::Receipt, RuntimeCommandError> {
        let after_anchor = matches!(
            command,
            octarium_agent_protocol::SessionIntent::ReadHistory {
                anchor: octarium_agent_protocol::HistoryAnchor::After(_),
            }
        );
        // Test-only semantic trace tags exercise optional neutral controls;
        // the production Pi encoder deliberately does not implement them.
        let command = match command {
            octarium_agent_protocol::SessionIntent::DecidePermission { request, decision } => {
                serde_json::json!({"type":"decide_permission", "request":request, "decision":format!("{decision:?}")})
            }
            octarium_agent_protocol::SessionIntent::ResumeQueue => {
                serde_json::json!({"type":"resume_queue"})
            }
            other => crate::pi::agent::commands::encode_intent(other)?,
        };

        if let Some(error) = self.send_error.clone() {
            return Err(error);
        }
        let mut trace = self.trace.lock().unwrap();
        if after_anchor && trace.fail_after_history_invalid_command {
            return Err(RuntimeCommandError::InvalidCommand);
        }
        let id = format!("issued-{}", trace.commands.len() + 1);
        trace
            .commands
            .push((session_id.clone(), id.clone(), command));
        Ok(octarium_agent_protocol::Receipt::new(id))
    }

    fn stop(&mut self, session_id: &SessionId, _timeout: Duration) -> RuntimeStopOutcome {
        let generation = self.running.get(session_id).copied().unwrap_or(0);
        self.stop_calls.push((session_id.clone(), generation));
        if let Some(outcome) = self.stop_outcomes.remove(session_id) {
            return outcome;
        }
        self.running.remove(session_id);
        RuntimeStopOutcome::Stopped {
            session_id: session_id.clone(),
            generation,
            code: None,
        }
    }

    fn extension_response_typed(
        &mut self,
        session_id: &SessionId,
        response: octarium_agent_protocol::ExtensionReply,
    ) -> Result<(), RuntimeCommandError> {
        let response: crate::pi::protocol::ExtensionUiResponse = response.into();

        if let Some(error) = self.send_error.clone() {
            return Err(error);
        }
        self.trace
            .lock()
            .unwrap()
            .extension_responses
            .push((session_id.clone(), response));
        Ok(())
    }

    fn poll(&mut self) -> Vec<crate::runtime::RuntimeEvent> {
        let events: Vec<crate::pi::process::RuntimeEvent> = {
            let barrier = self.trace.lock().unwrap().poll_barrier.take();
            if let Some((entered, release)) = barrier {
                let _ = entered.send(());
                let _ = release.recv();
            }
            let events = std::mem::take(&mut self.trace.lock().unwrap().events);
            for event in &events {
                if matches!(
                    event.kind,
                    crate::pi::process::RuntimeEventKind::Exited { .. }
                ) && self.running.get(&event.session_id) == Some(&event.generation)
                {
                    self.running.remove(&event.session_id);
                }
            }
            events
        };
        let mut normalized: Vec<_> = events
            .into_iter()
            .map(|event| {
                let accepted = match &event.kind {
                    crate::pi::process::RuntimeEventKind::Record(
                        crate::pi::protocol::DecodedRecord::Response(response),
                    ) => self
                        .trace
                        .lock()
                        .unwrap()
                        .commands
                        .iter()
                        .find(|(session, request, _)| {
                            session == &event.session_id
                                && Some(request.as_str()) == response.id.as_deref()
                        })
                        .and_then(|(_, _, command)| command["type"].as_str().map(str::to_owned)),
                    _ => None,
                };
                crate::pi::agent::runtime::normalize_event(event, accepted.as_deref())
            })
            .collect();
        normalized.extend(std::mem::take(
            &mut self.trace.lock().unwrap().neutral_events,
        ));
        normalized
    }
}

/// All the moving parts a test needs to drive the backend and inspect it.
struct Harness {
    /// Keeps the isolated metadata/draft store and project root alive.
    _dir: tempfile::TempDir,
    backend: LocalBackend,
    worker: FixtureWorker,
    workspace: WorkspaceKey,
    project_root: PathBuf,
    /// The queued worker jobs, so a test can run the off-thread start/stop/poll
    /// work deterministically instead of spawning a real thread.
    jobs: JobQueue,
    trace: Arc<Mutex<RuntimeTrace>>,
}

/// Existing synchronous fixtures wait for saved discovery/hydration while keeping
/// every assertion intact. Held-worker controls use `inner` directly.
struct FixtureWorker {
    inner: LocalBackendWorker<FakeRuntime>,
    jobs: JobQueue,
}

impl std::ops::Deref for FixtureWorker {
    type Target = LocalBackendWorker<FakeRuntime>;
    fn deref(&self) -> &Self::Target {
        &self.inner
    }
}

impl std::ops::DerefMut for FixtureWorker {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.inner
    }
}

impl FixtureWorker {
    fn open_session(
        &mut self,
        key: octarium_api::identity::SessionKey,
    ) -> Result<octarium_api::CommandResult, octarium_api::BackendError> {
        let result = self.inner.open_session(key);
        self.settle_opening();
        result
    }
    fn settings(
        &mut self,
        key: octarium_api::identity::SessionKey,
        intent: octarium_api::commands::SettingsIntent,
    ) -> Result<octarium_api::CommandResult, octarium_api::BackendError> {
        let result = self.inner.settings(key, intent);
        self.settle_opening();
        result
    }
    fn run_once(&mut self) -> usize {
        let count = self.inner.run_once();
        self.settle_opening();
        count
    }
    fn settle_opening(&mut self) {
        let mut advanced = false;
        for _ in 0..8 {
            if !self.inner.has_opening_work() {
                if advanced {
                    loop {
                        let job = self.jobs.lock().unwrap().pop_front();
                        match job {
                            Some(job) => job(),
                            None => break,
                        }
                    }
                }
                return;
            }
            advanced = true;
            loop {
                let job = self.jobs.lock().unwrap().pop_front();
                match job {
                    Some(job) => job(),
                    None => break,
                }
            }
            self.inner.pump();
        }
        assert!(
            !self.inner.has_opening_work(),
            "fixture opening did not settle"
        );
    }
}

fn harness() -> Harness {
    harness_with_opening_executor(None)
}

fn harness_with_opening_executor(opening: Option<WorkerSpawner>) -> Harness {
    harness_with_executors(opening, None)
}

fn harness_with_executors(
    opening: Option<WorkerSpawner>,
    discovery: Option<WorkerSpawner>,
) -> Harness {
    harness_with_preview_policy(opening, discovery, None)
}

fn harness_with_preview_policy(
    opening: Option<WorkerSpawner>,
    discovery: Option<WorkerSpawner>,
    preview: Option<crate::sessions::service::HistoryPreviewPolicy>,
) -> Harness {
    harness_with_catalog_policy(opening, discovery, preview, None)
}

fn harness_with_catalog_policy(
    opening: Option<WorkerSpawner>,
    discovery: Option<WorkerSpawner>,
    preview: Option<crate::sessions::service::HistoryPreviewPolicy>,
    catalog: Option<Arc<dyn octarium_agent_protocol::AgentCatalog>>,
) -> Harness {
    harness_with_agent_policy(
        opening,
        discovery,
        preview,
        catalog,
        Arc::new(octarium_pi::test_support::FixtureProfile),
    )
}

fn harness_with_agent_policy(
    opening: Option<WorkerSpawner>,
    discovery: Option<WorkerSpawner>,
    preview: Option<crate::sessions::service::HistoryPreviewPolicy>,
    catalog: Option<Arc<dyn octarium_agent_protocol::AgentCatalog>>,
    profile: Arc<dyn octarium_agent_protocol::AgentProfile>,
) -> Harness {
    harness_with_agent_and_placeholder_policy(opening, discovery, preview, catalog, profile, false)
}

fn harness_with_agent_and_placeholder_policy(
    opening: Option<WorkerSpawner>,
    discovery: Option<WorkerSpawner>,
    preview: Option<crate::sessions::service::HistoryPreviewPolicy>,
    catalog: Option<Arc<dyn octarium_agent_protocol::AgentCatalog>>,
    profile: Arc<dyn octarium_agent_protocol::AgentProfile>,
    placeholder: bool,
) -> Harness {
    let dir = tempdir().unwrap();
    let project_root = dir.path().join("project");
    fs::create_dir_all(&project_root).unwrap();
    let session_root = dir.path().join("sessions");
    fs::create_dir_all(&session_root).unwrap();

    let metadata_path = dir.path().join("ui-metadata.json");
    let metadata = UiMetadataStore::new(&metadata_path);
    let drafts = DraftStore::for_metadata_path(&metadata_path);
    let backend_id = BackendId::parse("local-test").unwrap();

    // Real durable registry; register one project + workspace through the
    // production adapter so the backend resolves a genuine workspace root.
    let registry = WorkspaceRegistryAdapter::migrate_and_open(
        &metadata,
        &drafts,
        "gen-one",
        backend_id.clone(),
    )
    .unwrap();
    let octarium_api::commands::CommandResult::ProjectRegistered(project) = registry
        .register_project(project_root.clone(), "Project".into(), None)
        .unwrap()
    else {
        panic!("expected a registered project");
    };
    let workspace_id = if placeholder {
        registry
            .allocate_placeholder_workspace(&project.id)
            .unwrap()
            .id
    } else {
        let id = WorkspaceId::parse("ws-main").unwrap();
        registry
            .register_workspace(WorkspaceDefinition {
                id: id.clone(),
                project_id: project.id.clone(),
                checkout: None,
                name: "Main".into(),
                session_ids: vec![],
            })
            .unwrap();
        id
    };

    let workspace = WorkspaceKey {
        backend: backend_id.clone(),
        workspace: workspace_id,
    };
    let service = super::allocate_service_id(backend_id.clone());
    let jobs: JobQueue = Arc::new(Mutex::new(VecDeque::new()));
    let trace = Arc::new(Mutex::new(RuntimeTrace::default()));
    let runtime = RuntimeService::with_runtime(
        service,
        FakeRuntime {
            trace: trace.clone(),
            ..Default::default()
        },
        WorkerSpawner::queued(Arc::clone(&jobs)),
        session_root.clone(),
    );
    let runtime = match opening {
        Some(executor) => runtime.with_opening_executor(executor),
        None => runtime,
    };
    let runtime = match discovery {
        Some(executor) => runtime.with_discovery_executor(executor),
        None => runtime,
    };
    let runtime = match preview {
        Some(policy) => runtime.with_history_preview_policy(policy),
        None => runtime,
    };

    let runtime = match catalog.clone() {
        Some(catalog) => runtime.with_agent_catalog(catalog),
        None => runtime,
    }
    .with_agent_profile(Some(profile));
    let files = FileServiceAdapter::new(
        WorkspaceService::for_workspace(project.id.as_path(), workspace.workspace.clone())
            .expect("workspace service"),
        workspace.clone(),
    );

    let config = LocalBackendConfig {
        backend_id: workspace.backend.clone(),
        workspace: workspace.clone(),
        offline_reader: std::sync::Arc::new(|root: &Path| {
            // Deterministic test catalog: one model with two levels, no
            // virtual routing. It never consults a developer SDK store.
            let _ = root;
            Ok(read_test_offline_settings())
        }),
        capabilities: octarium_api::Capabilities {
            sessions: true,
            settings: true,
            extensions: true,
            files: true,
            file_save: true,
            workspace_registry: true,
            request_capacity: std::num::NonZeroUsize::new(REQUEST_CAPACITY).unwrap(),
            subscription_capacity: std::num::NonZeroUsize::new(256).unwrap(),
            lifetime: octarium_api::LocalLifetimePolicy::desktop(),
        },
    };
    let mut config = config;
    if let Some(catalog) = catalog {
        config.offline_reader = Arc::new(move |workspace| {
            catalog
                .model_catalog(workspace)
                .map_err(|error| error.to_string())
        });
    }
    let (backend, worker) = LocalBackend::new(config, runtime, files, registry);
    Harness {
        _dir: dir,
        backend,
        worker: FixtureWorker {
            inner: worker,
            jobs: jobs.clone(),
        },
        workspace,
        project_root,
        jobs,
        trace,
    }
}

impl Harness {
    fn run_held_job(&self, index: usize) {
        let job = self
            .jobs
            .lock()
            .unwrap()
            .remove(index)
            .expect("held production job");
        job();
    }

    fn saved_fixture(&self, id: &str) -> (PathBuf, Vec<u8>) {
        let path = self
            ._dir
            .path()
            .join("sessions")
            .join(format!("different-filename-{id}.jsonl"));
        let records = [
            serde_json::json!({"type":"session","version":3,"id":id,"cwd":self.project_root}),
            serde_json::json!({"type":"model_change","id":"model","parentId":null,"provider":"p","modelId":"a"}),
            serde_json::json!({"type":"thinking_level_change","id":"thinking","parentId":"model","thinkingLevel":"low"}),
            serde_json::json!({"type":"message","id":"user","parentId":"thinking","message":{"role":"user","content":"First exact message\nnext line"}}),
            serde_json::json!({"type":"model_change","id":"discarded","parentId":"user","provider":"p","modelId":"b"}),
            serde_json::json!({"type":"custom","id":"hidden","parentId":"user","customType":"private","data":{"bytes":"retained"}}),
            serde_json::json!({"type":"session_info","id":"title","parentId":"hidden","name":"  Exact saved title  "}),
            serde_json::json!({"type":"future-kind","id":"future","parentId":"title","payload":[1,{"unknown":true}]}),
            serde_json::json!({"type":"thinking_level_change","id":"tail","parentId":"future","thinkingLevel":"high"}),
        ];
        let bytes = records
            .iter()
            .map(|record| format!("{record}\n"))
            .collect::<String>()
            .into_bytes();
        fs::write(&path, &bytes).unwrap();
        (path, bytes)
    }

    fn held_saved_open(
        &mut self,
        key: &octarium_api::identity::SessionKey,
    ) -> octarium_api::RequestHandle<octarium_api::CommandResult> {
        let handle = self
            .backend
            .command(Command::OpenSession {
                session: key.clone(),
            })
            .unwrap();
        self.worker.inner.run_once();
        assert!(matches!(handle.try_poll().unwrap(), RequestPoll::Pending));
        assert!(!self.worker.state.sessions.contains(&key.session));
        self.run_held_job(0); // configured discovery
        self.worker.inner.pump();
        assert!(matches!(
            handle.try_poll().unwrap(),
            RequestPoll::Ready(Ok(_))
        ));
        handle
    }

    fn issued(&self, kind: &str) -> String {
        self.trace
            .lock()
            .unwrap()
            .commands
            .iter()
            .rev()
            .find(|(_, _, command)| command["type"] == kind)
            .expect("issued command")
            .1
            .clone()
    }

    fn command_count(&self, kind: &str) -> usize {
        self.trace
            .lock()
            .unwrap()
            .commands
            .iter()
            .filter(|(_, _, c)| c["type"] == kind)
            .count()
    }

    fn reply(
        &mut self,
        key: &octarium_api::identity::SessionKey,
        generation: u64,
        request: &str,
        success: bool,
        data: Option<serde_json::Value>,
    ) {
        let mut raw = serde_json::json!({"type":"response","id":request,"success":success});
        if let Some(data) = data {
            raw["data"] = data;
        }
        if !success {
            raw["error"] = "fixture rejection".into();
        }
        self.trace.lock().unwrap().events.push(RuntimeEvent {
            observation: octarium_agent_protocol::AgentObservation::synthetic(),
            session_id: key.session.clone(),
            generation,
            kind: crate::pi::process::RuntimeEventKind::Record(crate::pi::protocol::decode_record(
                raw,
            )),
        });
        self.drain_runtime();
    }

    fn drain_runtime(&mut self) {
        for _ in 0..4 {
            self.worker.pump();
            self.run_jobs();
        }
        self.worker.pump();
    }

    fn settings_snapshot(
        &mut self,
        key: &octarium_api::identity::SessionKey,
    ) -> octarium_api::snapshots::SettingsSnapshot {
        let octarium_api::QueryResult::Settings(settings) =
            self.worker.session_settings(key.clone()).unwrap()
        else {
            panic!("settings query");
        };
        *settings
    }

    fn thinking_setter(&mut self, key: &octarium_api::identity::SessionKey) -> String {
        let handle = self
            .backend
            .command(Command::Settings {
                session: key.clone(),
                intent: octarium_api::commands::SettingsIntent::Thinking(
                    octarium_api::commands::ThinkingChoice("high".into()),
                ),
            })
            .unwrap();
        self.worker.run_once();
        assert!(matches!(
            handle.try_poll().unwrap(),
            RequestPoll::Ready(Ok(_))
        ));
        self.issued("set_thinking_level")
    }
    fn settle_attached_settings(&mut self, key: &octarium_api::identity::SessionKey) {
        let generation = self.worker.attached_generation(key).unwrap();
        let state = self.issued("get_state");
        self.reply(
            key,
            generation,
            &state,
            true,
            Some(effective_state(key, "high")),
        );
        let levels = self.issued("get_available_thinking_levels");
        self.reply(
            key,
            generation,
            &levels,
            true,
            Some(serde_json::json!({"levels":["off","low","high"]})),
        );
        let history = self.issued("get_entries");
        self.reply(
            key,
            generation,
            &history,
            true,
            Some(serde_json::json!({"entries":[],"leafId":null})),
        );
        assert!(!self.settings_snapshot(key).pending);
    }
    fn session_key(&self, id: &str) -> octarium_api::identity::SessionKey {
        octarium_api::identity::SessionKey {
            workspace: self.workspace.clone(),
            session: SessionId::new(id),
        }
    }

    /// Runs every currently-queued worker job to completion. Production spawns
    /// one OS thread per job; tests run them inline so the start/stop/poll path
    /// is deterministic.
    fn run_jobs(&self) {
        loop {
            let job = self.jobs.lock().expect("job queue").pop_front();
            match job {
                Some(job) => job(),
                None => break,
            }
        }
    }

    /// Drives the backend until the runtime attaches a generation for `id`: run
    /// queued start jobs, then pump the service so the start outcome attaches.
    fn settle_start(&mut self, id: &SessionId) {
        let key = self.session_key(&id.0);
        for _ in 0..8 {
            self.run_jobs();
            self.worker.pump();
            if self.worker.attached_generation(&key).is_some() {
                return;
            }
        }
    }

    /// Replaces the offline catalog reader for the failure path.
    fn set_offline_reader(&mut self, reader: octarium_agent_protocol::ModelCatalogReader) {
        self.worker.set_offline_reader(reader);
    }
}

fn effective_state(key: &octarium_api::identity::SessionKey, thinking: &str) -> serde_json::Value {
    serde_json::json!({"sessionId":key.session.0,"model":{"provider":"p","id":"m","name":"Model","reasoning":true},"thinkingLevel":thinking})
}

/// Opens a session through the API and attaches a runtime by delivering one
/// first prompt. Opening alone is dormant; the first prompt captures the argv
/// and triggers the start, which the queued worker then attaches.
fn open_and_attach(h: &mut Harness, id: &str) -> octarium_api::identity::SessionKey {
    let key = h.session_key(id);
    let handle = h
        .backend
        .command(Command::OpenSession {
            session: key.clone(),
        })
        .unwrap();
    h.worker.run_once();
    let RequestPoll::Ready(Ok(octarium_api::CommandResult::SessionOpened(opened))) =
        handle.try_poll().unwrap()
    else {
        panic!("expected a session-opened receipt");
    };
    assert_eq!(opened, key);

    // The first prompt is the start trigger; it defers while the start is in
    // flight and is flushed exactly once on attachment.
    let prompt = h
        .backend
        .command(Command::Prompt {
            session: key.clone(),
            text: "first prompt".into(),
            mode: octarium_api::commands::PromptMode::Prompt,
        })
        .unwrap();
    h.worker.run_once();
    h.settle_start(&key.session);
    let RequestPoll::Ready(Ok(octarium_api::CommandResult::Delivered(receipt))) =
        prompt.try_poll().unwrap()
    else {
        panic!("expected a deferred delivery receipt");
    };
    assert!(receipt.prompt_version.is_some());

    // Existing controls begin with a ready attached runtime. Attachment now
    // automatically reads settings, so settle those actual issued receipts
    // before exercising their original mutation/lifecycle behavior.
    h.settle_attached_settings(&key);

    key
}

fn routed_extension(
    h: &mut Harness,
    key: &octarium_api::SessionKey,
    request: &str,
    method: &str,
    timeout: Option<u64>,
) -> octarium_api::identity::ExtensionRequestVersion {
    let generation = h.worker.attached_generation(key).unwrap();
    h.trace.lock().unwrap().events.push(RuntimeEvent {
        observation: octarium_agent_protocol::AgentObservation::synthetic(),
session_id: key.session.clone(),
        generation,
        kind: crate::pi::process::RuntimeEventKind::Record(crate::pi::protocol::decode_record(
            serde_json::json!({"type":"extension_ui_request","id":request,"method":method,"timeout":timeout}),
        )),
    });
    h.worker
        .state
        .services
        .runtime
        .drain(Duration::from_millis(4));
    h.run_jobs();
    h.worker.inner.pump();
    h.drain_runtime();
    public_snapshot(h, key)
        .extension_request_version
        .expect("observed routed version")
}

fn extension_submit(
    h: &Harness,
    lease: &octarium_api::identity::RuntimeLease,
    version: octarium_api::identity::ExtensionRequestVersion,
    request: &str,
    answer: octarium_api::commands::ExtensionAnswer,
) -> octarium_api::RequestHandle<octarium_api::CommandResult> {
    h.backend
        .command(Command::RespondToExtension {
            lease: lease.clone(),
            request: request.into(),
            version,
            answer,
        })
        .unwrap()
}

fn extension_error(handle: &octarium_api::RequestHandle<octarium_api::CommandResult>) -> ErrorCode {
    let RequestPoll::Ready(Err(error)) = handle.try_poll().unwrap() else {
        panic!("expected refused extension reply");
    };
    error.code
}

fn public_snapshot(
    h: &mut Harness,
    key: &octarium_api::SessionKey,
) -> octarium_api::snapshots::SessionSnapshot {
    let query = h
        .backend
        .query(Query::Session {
            session: key.clone(),
        })
        .unwrap();
    h.worker.inner.run_once();
    let RequestPoll::Ready(Ok(octarium_api::QueryResult::Session(snapshot))) =
        query.try_poll().unwrap()
    else {
        panic!("public session query");
    };
    *snapshot
}

fn projection_equivalence(
    h: &mut Harness,
    key: &octarium_api::SessionKey,
    subscription: &octarium_api::Subscription<octarium_api::events::BackendEvent>,
) -> octarium_api::snapshots::SessionSnapshot {
    let snapshot = public_snapshot(h, key);
    let settings = h
        .backend
        .query(Query::Settings {
            session: key.clone(),
        })
        .unwrap();
    h.worker.inner.run_once();
    let RequestPoll::Ready(Ok(octarium_api::QueryResult::Settings(settings))) =
        settings.try_poll().unwrap()
    else {
        panic!("public settings query");
    };
    assert_eq!(format!("{:?}", snapshot.settings), format!("{settings:?}"));
    let bootstrap = h.backend.snapshot_subscribe(vec![], None).unwrap();
    let retained = bootstrap
        .snapshot
        .sessions
        .iter()
        .find(|s| s.key == *key)
        .unwrap();
    assert_eq!(format!("{snapshot:?}"), format!("{retained:?}"));
    let mut last = None;
    let mut cursor = None;
    while let octarium_api::SubscriptionPoll::Event(event) = subscription.try_poll().unwrap() {
        assert_eq!(event.cursor.service, bootstrap.snapshot.cursor.service);
        if let Some(previous) = cursor {
            assert!(event.cursor.revision > previous);
        }
        cursor = Some(event.cursor.revision);
        if let octarium_api::events::BackendEvent::SessionChanged(changed) = event.value
            && changed.key == *key
        {
            last = Some(changed);
        }
    }
    let last = last.expect("changed projection published");
    assert_eq!(format!("{snapshot:?}"), format!("{last:?}"));
    snapshot
}

fn editor_event(
    h: &mut Harness,
    key: &octarium_api::SessionKey,
    generation: u64,
    raw: serde_json::Value,
) {
    h.trace.lock().unwrap().events.push(RuntimeEvent {
        observation: octarium_agent_protocol::AgentObservation::synthetic(),
        session_id: key.session.clone(),
        generation,
        kind: crate::pi::process::RuntimeEventKind::Record(crate::pi::protocol::decode_record(raw)),
    });
    h.drain_runtime();
}

fn editor_arrival(h: &mut Harness, key: &octarium_api::SessionKey, text: &str) {
    let generation = h.worker.attached_generation(key).unwrap();
    editor_event(
        h,
        key,
        generation,
        serde_json::json!({"type":"extension_ui_request","method":"set_editor_text","text":text}),
    );
}

mod catalog;

impl octarium_agent_protocol::SubagentObserver for FakeRuntime {
    fn validate(
        &mut self,
        _: &SessionId,
        action: &octarium_agent_protocol::SubagentAction,
    ) -> Result<(), RuntimeCommandError> {
        crate::pi::agent::subagents::encode_action(action).map(|_| ())
    }
    fn discover(
        &mut self,
        session: &SessionId,
    ) -> Result<octarium_agent_protocol::Receipt, RuntimeCommandError> {
        self.send(
            session,
            octarium_agent_protocol::SessionIntent::DiscoverCommands,
        )
    }
    fn refresh(
        &mut self,
        session: &SessionId,
    ) -> Result<octarium_agent_protocol::Receipt, RuntimeCommandError> {
        self.send_child_fixture(session, octarium_agent_protocol::SubagentAction::Refresh)
    }
    fn inspect(
        &mut self,
        session: &SessionId,
        request: octarium_domain::session::subagents::SubagentInspectionRequest,
    ) -> Result<octarium_agent_protocol::Receipt, RuntimeCommandError> {
        self.send_child_fixture(
            session,
            octarium_agent_protocol::SubagentAction::Inspect(request),
        )
    }
    fn steer(
        &mut self,
        session: &SessionId,
        request: octarium_domain::session::subagents::observation::ObservationSteerRequest,
    ) -> Result<octarium_agent_protocol::Receipt, RuntimeCommandError> {
        self.send_child_fixture(
            session,
            octarium_agent_protocol::SubagentAction::Steer(request),
        )
    }
}
impl FakeRuntime {
    fn send_child_fixture(
        &mut self,
        session: &SessionId,
        action: octarium_agent_protocol::SubagentAction,
    ) -> Result<octarium_agent_protocol::Receipt, RuntimeCommandError> {
        let command = crate::pi::agent::subagents::encode_action(&action)?;
        self.send(
            session,
            crate::pi::agent::commands::intent_from_command(command)?,
        )
    }
}

mod preview_lane;

#[test]
fn idle_worker_schedules_no_poll_interval() {
    let mut harness = harness();
    // One pump drains nothing and completes the first read-registry refresh, so
    // an idle worker has no short internal deadline left to poll for.
    harness.worker.pump();
    let now = std::time::Instant::now();
    let next = harness.worker.next_wake();
    assert!(
        next.is_none_or(|next| next >= now + std::time::Duration::from_millis(200)),
        "an idle worker must not schedule a poll interval: {next:?}"
    );
}
