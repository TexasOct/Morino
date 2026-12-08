//! Canonical composition shared by feature-local fixtures.
//!
//! The caller retains its original adapter spy, registry, catalog producer and
//! request completion controls. This helper constructs the real services only;
//! it does not interpret events or supply a UI execution loop.

use std::path::PathBuf;

use octarium_agent_protocol::AgentRuntimeHost as RuntimeAdapter;
use octarium_service::{LocalBackend, LocalBackendConfig, LocalBackendWorker};
use octarium_sessions::service::RuntimeService;
use octarium_sessions::service::WorkerSpawner;
use octarium_store::{
    files::{FileServiceAdapter, WorkspaceService},
    workspaces::WorkspaceRegistryAdapter,
};

pub fn compose<R: RuntimeAdapter + 'static>(
    config: LocalBackendConfig,
    adapter: R,
    session_root: PathBuf,
    project: &ProjectId,
    registry: WorkspaceRegistryAdapter,
    registration: octarium_agent_protocol::AgentRegistration,
) -> (LocalBackend, LocalBackendWorker<R>) {
    compose_with_spawner(
        config,
        adapter,
        WorkerSpawner::threaded(),
        session_root,
        project,
        registry,
        registration,
        None,
    )
}

/// Composition with a caller-selected job executor, so a fixture can own the
/// exact worker chronology instead of racing OS threads.
#[allow(clippy::too_many_arguments)]
pub fn compose_with_spawner<R: RuntimeAdapter + 'static>(
    config: LocalBackendConfig,
    adapter: R,
    spawner: WorkerSpawner,
    session_root: PathBuf,
    project: &ProjectId,
    registry: WorkspaceRegistryAdapter,
    registration: octarium_agent_protocol::AgentRegistration,
    initial: Option<octarium_domain::SessionSummary>,
) -> (LocalBackend, LocalBackendWorker<R>) {
    let (backend, worker, _) = compose_with_spawner_and_runtime(
        config,
        adapter,
        spawner,
        session_root,
        project,
        registry,
        registration,
        initial,
    );
    (backend, worker)
}

/// Retains the actual service admission mutex for contention tests.
#[allow(clippy::too_many_arguments)]
pub fn compose_with_spawner_and_runtime<R: RuntimeAdapter + 'static>(
    config: LocalBackendConfig,
    adapter: R,
    spawner: WorkerSpawner,
    session_root: PathBuf,
    project: &ProjectId,
    registry: WorkspaceRegistryAdapter,
    registration: octarium_agent_protocol::AgentRegistration,
    initial: Option<octarium_domain::SessionSummary>,
) -> (LocalBackend, LocalBackendWorker<R>, Arc<Mutex<R>>) {
    let mut service = RuntimeService::with_catalog_runtime(
        octarium_service::allocate_service_id(config.backend_id.clone()),
        adapter,
        spawner,
        session_root,
        registration
            .catalog
            .expect("fixture registration has a catalog"),
    )
    .with_agent_profile(Some(registration.profile));
    let runtime = service.test_runtime();
    if let Some(summary) = initial {
        let id = summary.id.clone();
        service
            .open(config.workspace.clone(), summary)
            .expect("fixture locator supported by its catalog");
        service
            .ensure_runtime(&id, Default::default())
            .expect("the registered no-prompt start is accepted");
    }
    let files = FileServiceAdapter::new(
        WorkspaceService::for_workspace(project.as_path(), config.workspace.workspace.clone())
            .unwrap(),
        config.workspace.clone(),
    );
    let (backend, worker) = LocalBackend::new(config, service, files, registry);
    (backend, worker, runtime)
}

// Controlled public Backend for feature tests.
//
// Execution, receipts and publication still own their real identities here:
// commands are admitted into a bounded request queue that the test completes,
// session snapshots are published through the actual [`EventHub`], and
// `RequestOutcome` queries are answered from the retained original request.
// Nothing in this module fabricates a UI-side execution owner.

use std::{
    collections::HashMap,
    num::NonZeroUsize,
    path::Path,
    sync::{Arc, Mutex},
};

use octarium_api::{
    Backend, BackendError, BackendHandle, Cancellation, Capabilities, Command, CommandResult,
    ErrorCode, LocalLifetimePolicy, Query, QueryResult, RequestHandle, RequestId, ServiceId,
    SnapshotSubscription, Wake, WorkspaceKey,
    events::{BackendEvent, EventHub},
    identity::{EventCursor, ResourceKey},
    requests::{
        AdmittedRequest, Completion, RequestQueue, RequestReceiver, RequestSequence,
        RetainedOutcome,
    },
    snapshots::{BackendSnapshot, RegistrySnapshot, SessionSnapshot},
};
use octarium_domain::workspace::{ProjectId, WorkspaceDefinition};
use octarium_sync::PoisonExt;

type CommandReceiver = RequestReceiver<Command, CommandResult>;
type QueryReceiver = RequestReceiver<Query, QueryResult>;

/// One controlled Backend serving a single workspace scope.
pub struct ControlledBackend {
    service: ServiceId,
    capabilities: Capabilities,
    hub: EventHub<BackendSnapshot, BackendEvent>,
    commands: RequestQueue<Command, CommandResult>,
    command_receiver: Mutex<CommandReceiver>,
    queries: RequestQueue<Query, QueryResult>,
    query_receiver: Mutex<QueryReceiver>,
    originals: Mutex<HashMap<RequestId, Completion<CommandResult>>>,
}

impl ControlledBackend {
    /// Builds a fixture whose workspace already contains one registered project.
    pub fn for_workspace(capacity: usize, workspace: WorkspaceKey) -> Arc<Self> {
        Self::build(capacity, workspace, Self::default_capabilities(capacity))
    }

    fn default_capabilities(capacity: usize) -> Capabilities {
        let capacity = NonZeroUsize::new(capacity).expect("positive fixture capacity");
        Capabilities {
            sessions: true,
            settings: true,
            extensions: true,
            files: false,
            file_save: false,
            workspace_registry: false,
            request_capacity: capacity,
            subscription_capacity: capacity,
            lifetime: LocalLifetimePolicy::desktop(),
        }
    }

    fn build(capacity: usize, workspace: WorkspaceKey, capabilities: Capabilities) -> Arc<Self> {
        let service = ServiceId {
            backend: workspace.backend.clone(),
            epoch: 61,
        };
        let capacity = NonZeroUsize::new(capacity).expect("positive fixture capacity");
        let snapshot = BackendSnapshot {
            terminal_agents: Vec::new(),
            queue_recoveries: Vec::new(),
            cursor: EventCursor {
                service: service.clone(),
                revision: 0,
            },
            registry: RegistrySnapshot {
                version: None,
                archived_projects: Default::default(),
                host_name: None,
                workspace_naming: HashMap::from([(
                    workspace.workspace.clone(),
                    octarium_domain::workspace::WorkspaceNaming::user(),
                )]),
                projects: vec![],
                workspaces: vec![WorkspaceDefinition {
                    id: workspace.workspace.clone(),
                    project_id: ProjectId::from_persisted_path(Path::new("/workspace")).unwrap(),
                    checkout: None,
                    name: "Controlled project".into(),
                    session_ids: vec![],
                }],
            },
            sessions: vec![],
        };
        let sequence = RequestSequence::new(service.clone());
        let (commands, command_receiver) =
            RequestQueue::bounded_with_sequence(sequence.clone(), capacity);
        let (queries, query_receiver) = RequestQueue::bounded_with_sequence(sequence, capacity);
        Arc::new(Self {
            hub: EventHub::new(service.clone(), snapshot),
            service,
            capabilities,
            commands,
            command_receiver: Mutex::new(command_receiver),
            queries,
            query_receiver: Mutex::new(query_receiver),
            originals: Mutex::new(HashMap::new()),
        })
    }

    pub fn service(&self) -> &ServiceId {
        &self.service
    }

    /// The exact public handle a `SessionsHandle`/`AppView` binding receives.
    pub fn handle(self: &Arc<Self>) -> BackendHandle {
        self.clone()
    }

    /// Publishes one real session projection and its matching event.
    pub fn publish_session(&self, snapshot: SessionSnapshot) {
        let snapshot = Arc::new(snapshot);
        self.hub
            .publish(|state| {
                state.sessions.retain(|old| old.key != snapshot.key);
                state.sessions.push(snapshot.clone());
                BackendEvent::SessionChanged(snapshot)
            })
            .expect("session publication");
    }

    /// Next admitted command whose completion has begun executing.
    #[track_caller]
    pub fn next(&self) -> AdmittedRequest<Command, CommandResult> {
        self.try_next().expect("expected an admitted command")
    }

    pub fn try_next(&self) -> Option<AdmittedRequest<Command, CommandResult>> {
        let admitted = self.command_receiver.lock_or_recover().try_recv().ok()?;
        assert!(admitted.completion.begin_execution().unwrap());
        Some(admitted)
    }

    /// Completes the next opening request with its original session identity.
    pub fn complete_open(&self) {
        let request = self.next();
        let session = match &request.payload {
            Command::OpenSession { session, .. }
            | Command::OpenSessionAt { session, .. }
            | Command::OpenSessionInitialized { session, .. } => session.clone(),
            other => panic!("expected an opening request, found {other:?}"),
        };
        request
            .completion
            .complete(Ok(CommandResult::SessionOpened(session)))
            .unwrap();
    }

    fn answer_request_outcome(&self, request: &RequestId) -> Result<QueryResult, BackendError> {
        self.service.validate_request(request)?;
        let originals = self.originals.lock_or_recover();
        let original = originals
            .get(request)
            .ok_or_else(|| BackendError::new(ErrorCode::Unsupported, "unknown original request"))?;
        let outcome = match original.handle().try_poll()? {
            octarium_api::requests::RequestPoll::Pending => {
                RetainedOutcome::Pending(original.phase()?)
            }
            octarium_api::requests::RequestPoll::Ready(result) => {
                RetainedOutcome::Command(result.map(Box::new))
            }
        };
        Ok(QueryResult::RequestOutcome(outcome))
    }
}

impl Backend for ControlledBackend {
    fn new_subagent_inspection(
        &self,
        target: octarium_domain::session::subagents::SubagentInspectionTarget,
        lines: usize,
    ) -> Result<octarium_domain::session::subagents::SubagentInspectionRequest, BackendError> {
        use octarium_domain::session::subagents::{
            SubagentInspectionRequest, SubagentInspectionTarget,
            observation::ObservationInspectRequest,
        };
        if !(1..=octarium_domain::session::subagents::MAX_INSPECTION_MESSAGES).contains(&lines) {
            return Err(BackendError::new(
                ErrorCode::InvalidInput,
                "invalid fixture inspection limit",
            ));
        }
        let request_id = next_fixture_request();
        Ok(match target {
            SubagentInspectionTarget::Observation(target) => {
                SubagentInspectionRequest::Observation(ObservationInspectRequest {
                    request_id,
                    target,
                    limit: lines,
                })
            }
        })
    }
    fn new_subagent_steering(
        &self,
        target: octarium_domain::session::subagents::observation::ObservationTarget,
        text: String,
    ) -> Result<
        octarium_domain::session::subagents::observation::ObservationSteerRequest,
        BackendError,
    > {
        Ok(
            octarium_domain::session::subagents::observation::ObservationSteerRequest {
                request_id: next_fixture_request(),
                target,
                message: text,
                receipt_only: false,
            },
        )
    }
    fn identity(&self) -> ServiceId {
        self.service.clone()
    }

    fn capabilities(&self) -> Capabilities {
        self.capabilities.clone()
    }

    fn command(&self, command: Command) -> Result<RequestHandle<CommandResult>, BackendError> {
        let (handle, completion) = self.commands.admit(command)?;
        self.originals
            .lock_or_recover()
            .insert(handle.id().clone(), completion);
        Ok(handle)
    }

    fn query(&self, query: Query) -> Result<RequestHandle<QueryResult>, BackendError> {
        if let Query::RequestOutcome { ref request } = query {
            let outcome = self.answer_request_outcome(request)?;
            let handle = self.queries.submit(query)?;
            let admitted = self.query_receiver.lock_or_recover().try_recv().unwrap();
            assert!(admitted.completion.begin_execution().unwrap());
            admitted.completion.complete(Ok(outcome)).unwrap();
            return Ok(handle);
        }
        self.queries.submit(query)
    }

    fn snapshot_subscribe(
        &self,
        _resources: Vec<ResourceKey>,
        wake: Option<Wake>,
    ) -> Result<SnapshotSubscription, BackendError> {
        let bootstrap = self
            .hub
            .snapshot_subscribe(self.capabilities.subscription_capacity, wake)?;
        let mut snapshot = bootstrap.snapshot;
        snapshot.cursor = bootstrap.cursor;
        Ok(SnapshotSubscription {
            snapshot,
            subscription: bootstrap.subscription,
        })
    }

    fn cancel(&self, request: &RequestId) -> Result<Cancellation, BackendError> {
        self.service.validate_request(request)?;
        self.originals
            .lock_or_recover()
            .get(request)
            .ok_or_else(|| BackendError::new(ErrorCode::Unsupported, "unknown original request"))?
            .cancel()
    }
}

// Deterministic identity for controlled semantic requests, no native wire encoder.
fn next_fixture_request() -> String {
    static REQUEST: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    format!(
        "fixture_{}",
        REQUEST.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
    )
}
