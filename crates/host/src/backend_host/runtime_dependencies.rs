//! Captured runtime boundaries for each genuinely composed Host service.

use std::{
    any::Any,
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};

use morino_agent_protocol::{
    AccountedPoll, AgentCatalog, AgentCatalogError, AgentKey, AgentLaunchRequest, AgentProfile,
    AgentRegistration, AgentRegistry, AgentRuntimeHost, AgentStartError, AgentStartResult,
    BoundedPoll, BuiltinMcpServer, ExtensionReply, ModelCatalogReader, NativeSessionRef,
    PreparedStart, QueueCustody, Receipt, RecordedSelection, RegistryError, SessionIntent,
    StartPreparation, SubagentObserver,
};
use morino_agents::AgentDirectory;
use morino_api::{BackendError, ErrorCode, ServiceId, WorkspaceKey};
use morino_domain::{SessionId, session::permission::PermissionConsumer};
use morino_logging::{LogContext, Logger};
use morino_service::{SessionNamingService, SessionTitleObserver};
use morino_sessions::{WorkerSpawner, service::HistoryPreviewPolicy};

use super::execution::{self, ReservedRuntime};
use crate::{
    execution_reservations::{ExecutionClaim, ExecutionReservations, ReservationOwner},
    runtime::{AgentCommandError, AgentEnvelope, AgentStatus, AgentStopOutcome, AgentWake},
    workspaces::WorkspaceRegistryAdapter,
};

/// Supplies host-hosted loopback MCP servers for one session launch.
pub type SessionMcpProvider =
    Arc<dyn Fn(&WorkspaceKey, &SessionId) -> Vec<BuiltinMcpServer> + Send + Sync>;

/// Lazy runtime construction policy retained across Host lifetimes.
#[derive(Clone)]
pub struct RuntimeDependencies {
    logger: Option<Logger>,
    profile: Option<Arc<dyn AgentProfile>>,
    agents: Option<AgentDirectory>,
    runtime_factory: Arc<dyn Fn() -> Box<dyn AgentRuntimeHost> + Send + Sync>,
    catalog: Arc<dyn AgentCatalog>,
    execution_reservations: ExecutionReservations,
    reservations: Option<execution::ExecutionReservations>,
    opening_executor: Option<WorkerSpawner>,
    discovery_executor: Option<WorkerSpawner>,
    history_preview_policy: HistoryPreviewPolicy,
    naming_service: Option<Arc<dyn SessionNamingService>>,
    session_title_observer: Option<SessionTitleObserver>,
    notification_sink: Option<Arc<dyn morino_api::notifications::NotificationSink>>,
    scoped_workspace: Option<WorkspaceKey>,
    session_mcp_provider: Option<SessionMcpProvider>,
}

impl RuntimeDependencies {
    /// Desktop supplies all implementations; Backend owns lookup and dispatch.
    pub fn from_registry(registry: AgentRegistry, legacy: AgentKey) -> Result<Self, RegistryError> {
        let directory = AgentDirectory::new(registry, legacy)?;
        let factory = directory.clone();
        let mut dependencies =
            Self::from_catalog(move || factory.host(), directory.composite_catalog());
        dependencies.agents = Some(directory);
        Ok(dependencies)
    }
    pub fn agent_directory(&self) -> Option<AgentDirectory> {
        self.agents.clone()
    }
    /// Attach a dynamic predicate controlling which registered session agents
    /// are exposed to clients and admitted for newly created sessions.
    pub fn with_agent_enabled_filter(
        mut self,
        filter: Arc<dyn Fn(&str) -> bool + Send + Sync>,
    ) -> Self {
        if let Some(directory) = self.agents.take() {
            let directory = directory.with_enabled_filter(Some(filter));
            let factory = directory.clone();
            self.runtime_factory = Arc::new(move || factory.host());
            self = self.with_catalog(directory.composite_catalog());
            self.agents = Some(directory);
        }
        self
    }
    pub(super) fn scope_agents(
        mut self,
        registry: WorkspaceRegistryAdapter,
        workspace: WorkspaceKey,
        storage_override: Option<PathBuf>,
    ) -> Self {
        self.scoped_workspace = Some(workspace.clone());
        if let Some(directory) = &self.agents {
            let directory = directory
                .scoped(registry, workspace)
                .with_storage_override(storage_override);
            let factory = directory.clone();
            self.runtime_factory = Arc::new(move || factory.host());
            self = self.with_catalog(directory.composite_catalog());
            self.agents = Some(directory);
        }
        self
    }
    /// Capture the three matching parts of one registered implementation.
    pub fn from_registration(registration: AgentRegistration) -> Result<Self, RegistryError> {
        let catalog = registration
            .catalog
            .ok_or_else(|| RegistryError::NoCatalog(registration.profile.identity().key))?;
        let factory = registration.factory;
        Ok(Self::from_catalog(move || factory.host(), catalog).with_profile(registration.profile))
    }

    pub fn with_profile(mut self, profile: Arc<dyn AgentProfile>) -> Self {
        self.profile = Some(profile);
        self
    }
    pub fn profile(&self) -> Option<Arc<dyn AgentProfile>> {
        self.profile.clone()
    }

    /// Canonical composition: one catalog owns saved sources, storage and models.
    pub fn from_catalog<F>(runtime_factory: F, catalog: Arc<dyn AgentCatalog>) -> Self
    where
        F: Fn() -> Box<dyn AgentRuntimeHost> + Send + Sync + 'static,
    {
        Self {
            logger: None,
            profile: None,
            agents: None,
            runtime_factory: Arc::new(runtime_factory),
            catalog: catalog.clone(),
            execution_reservations: ExecutionReservations::with_catalog(catalog),
            reservations: None,
            opening_executor: None,
            discovery_executor: None,
            history_preview_policy: Default::default(),
            naming_service: None,
            session_title_observer: None,
            notification_sink: None,
            scoped_workspace: None,
            session_mcp_provider: None,
        }
    }

    pub fn with_session_mcp_provider(mut self, provider: SessionMcpProvider) -> Self {
        self.session_mcp_provider = Some(provider);
        self
    }

    fn attach_mcp(&self, mut request: AgentLaunchRequest) -> AgentLaunchRequest {
        if request.mcp_servers.is_empty()
            && let (Some(workspace), Some(provider)) =
                (&self.scoped_workspace, &self.session_mcp_provider)
        {
            request.mcp_servers = provider(workspace, &request.session);
        }
        request
    }

    pub fn with_naming_service(mut self, service: Arc<dyn SessionNamingService>) -> Self {
        self.naming_service = Some(service);
        self
    }

    pub(super) fn naming_service(&self) -> Option<Arc<dyn SessionNamingService>> {
        self.naming_service.clone()
    }

    pub fn with_session_title_observer(mut self, observer: SessionTitleObserver) -> Self {
        self.session_title_observer = Some(observer);
        self
    }

    pub(super) fn session_title_observer(&self) -> Option<SessionTitleObserver> {
        self.session_title_observer.clone()
    }

    pub fn with_notification_sink(
        mut self,
        sink: Arc<dyn morino_api::notifications::NotificationSink>,
    ) -> Self {
        self.notification_sink = Some(sink);
        self
    }

    pub(super) fn notification_sink(
        &self,
    ) -> Option<Arc<dyn morino_api::notifications::NotificationSink>> {
        self.notification_sink.clone()
    }

    pub fn with_catalog(mut self, catalog: Arc<dyn AgentCatalog>) -> Self {
        self.execution_reservations = self.execution_reservations.with_policy(catalog.clone());
        self.reservations = self
            .reservations
            .map(|reservations| reservations.with_policy(catalog.clone()));
        self.catalog = catalog;
        self
    }
    pub fn catalog(&self) -> Arc<dyn AgentCatalog> {
        self.catalog.clone()
    }
    pub fn storage_root(&self, workspace: &Path) -> Result<PathBuf, AgentCatalogError> {
        self.catalog.storage_root(workspace)
    }

    pub fn with_logger(mut self, logger: Logger) -> Self {
        self.logger = Some(logger);
        self
    }
    pub fn logger(&self) -> Option<&Logger> {
        self.logger.as_ref()
    }
    fn make_runtime(&self) -> Box<dyn AgentRuntimeHost> {
        let mut runtime = (self.runtime_factory)();
        runtime.set_logger(self.logger.clone());
        runtime
    }

    /// Shared admission authority captured by clones and resident composition.
    /// RuntimeService's historical start/send paths do not yet use this seam.
    pub fn execution_reservations(&self) -> ExecutionReservations {
        self.execution_reservations.clone()
    }

    /// Lazy policy shared by normal initial, candidate and recovery hosts.
    pub fn with_history_preview_policy(mut self, policy: HistoryPreviewPolicy) -> Self {
        self.history_preview_policy = policy;
        self
    }

    pub(super) fn history_preview_policy(&self) -> HistoryPreviewPolicy {
        self.history_preview_policy.clone()
    }

    /// Selects opening job execution for subsequently composed hosts.
    pub fn with_opening_executor(mut self, executor: WorkerSpawner) -> Self {
        self.opening_executor = Some(executor);
        self
    }

    pub(super) fn opening_executor(&self) -> Option<WorkerSpawner> {
        self.opening_executor.clone()
    }

    /// Selects discovery execution independently from history and catalog work.
    pub fn with_discovery_executor(mut self, executor: WorkerSpawner) -> Self {
        self.discovery_executor = Some(executor);
        self
    }

    pub(super) fn discovery_executor(&self) -> Option<WorkerSpawner> {
        self.discovery_executor.clone()
    }

    /// Execute one reserved startup after preflight and ownership revalidation.
    /// The caller must retain both the claim and returned adapter through cleanup.
    /// Errors retain the claim but do not return adapter/cleanup ownership. The
    /// production lifetime integration must handle that ownership before activation.
    pub fn start_reserved(
        &self,
        claim: &ExecutionClaim,
        owner: &ReservationOwner,
        selection: &RecordedSelection,
    ) -> Result<(Box<dyn AgentRuntimeHost>, u64), BackendError> {
        let mut started = None;
        let generation =
            self.execution_reservations
                .with_start(claim, owner, |project, root, file| {
                    std::fs::create_dir_all(root).map_err(|error| {
                        BackendError::new(ErrorCode::WriteFailed, error.to_string())
                    })?;
                    let actual_root = root.canonicalize().map_err(|error| {
                        BackendError::new(ErrorCode::ReadFailed, error.to_string())
                    })?;
                    if actual_root != root {
                        return Err(BackendError::new(
                            ErrorCode::ChangedDuringOperation,
                            "session root changed after creation",
                        ));
                    }
                    let mut runtime = self.make_runtime();
                    let generation = runtime
                        .start(self.attach_mcp(AgentLaunchRequest {
                            fresh_membership_epoch: None,
                            session: owner.session().clone(),
                            workspace: project.to_path_buf(),
                            storage_root: Some(root.to_path_buf()),
                            resume: file.map(NativeSessionRef::file),
                            selection: selection.clone(),
                            mcp_servers: Vec::new(),
                        }))
                        .map_err(|error| {
                            BackendError::new(ErrorCode::WorkerFailed, error.to_string())
                        })?;
                    started = Some(runtime);
                    Ok(generation.generation)
                })?;
        Ok((
            started.expect("successful reserved startup returned its adapter"),
            generation,
        ))
    }

    /// Start on the caller's retained adapter without constructing a replacement.
    /// Error, zero generation and callback unwind leave that adapter accessible
    /// for original cleanup. A Running status after error is not startup success.
    /// Factory panic before ownership publication remains a compatibility-helper
    /// limit; this borrowed seam never invokes the factory.
    pub fn start_reserved_on<A: AgentRuntimeHost + ?Sized>(
        &self,
        claim: &ExecutionClaim,
        owner: &ReservationOwner,
        runtime: &mut A,
        selection: &RecordedSelection,
    ) -> Result<u64, BackendError> {
        self.execution_reservations
            .with_start(claim, owner, |project, root, file| {
                std::fs::create_dir_all(root).map_err(|error| {
                    BackendError::new(ErrorCode::WriteFailed, error.to_string())
                })?;
                let actual_root = root
                    .canonicalize()
                    .map_err(|error| BackendError::new(ErrorCode::ReadFailed, error.to_string()))?;
                if actual_root != root {
                    return Err(BackendError::new(
                        ErrorCode::ChangedDuringOperation,
                        "session root changed after creation",
                    ));
                }
                runtime
                    .start(self.attach_mcp(AgentLaunchRequest {
                        fresh_membership_epoch: None,
                        session: owner.session().clone(),
                        workspace: project.to_path_buf(),
                        storage_root: Some(root.to_path_buf()),
                        resume: file.map(|file| NativeSessionRef::file(file.to_path_buf())),
                        selection: selection.clone(),
                        mcp_servers: Vec::new(),
                    }))
                    .map(|started| started.generation)
                    .map_err(|error| BackendError::new(ErrorCode::WorkerFailed, error.to_string()))
            })
    }

    pub(super) fn runtime(&self) -> BoxedAgentRuntimeHost {
        BoxedAgentRuntimeHost::new(
            self.make_runtime(),
            self.scoped_workspace.clone(),
            self.session_mcp_provider.clone(),
        )
    }

    pub(super) fn with_reservations(
        mut self,
        reservations: execution::ExecutionReservations,
    ) -> Self {
        self.reservations = Some(reservations);
        self
    }

    pub(super) fn scoped_runtime(&self, service: ServiceId) -> BoxedAgentRuntimeHost {
        match &self.reservations {
            Some(reservations) => BoxedAgentRuntimeHost::new(
                Box::new(ReservedRuntime::new(
                    self.make_runtime(),
                    reservations.clone(),
                    service,
                )),
                self.scoped_workspace.clone(),
                self.session_mcp_provider.clone(),
            ),
            None => self.runtime(),
        }
    }

    pub(super) fn offline_reader(&self) -> ModelCatalogReader {
        let catalog = self.catalog();
        Arc::new(move |workspace| {
            catalog
                .model_catalog(workspace)
                .map_err(|error| error.to_string())
        })
    }
}

pub(super) struct BoxedAgentRuntimeHost {
    inner: Box<dyn AgentRuntimeHost>,
    workspace: Option<WorkspaceKey>,
    mcp_provider: Option<SessionMcpProvider>,
}

impl BoxedAgentRuntimeHost {
    fn new(
        inner: Box<dyn AgentRuntimeHost>,
        workspace: Option<WorkspaceKey>,
        mcp_provider: Option<SessionMcpProvider>,
    ) -> Self {
        Self {
            inner,
            workspace,
            mcp_provider,
        }
    }

    fn attach_mcp(&self, mut request: AgentLaunchRequest) -> AgentLaunchRequest {
        if request.mcp_servers.is_empty()
            && let (Some(workspace), Some(provider)) = (&self.workspace, &self.mcp_provider)
        {
            request.mcp_servers = provider(workspace, &request.session);
        }
        request
    }
}

impl AgentRuntimeHost for BoxedAgentRuntimeHost {
    fn has_pending_cleanup(&self) -> bool {
        self.inner.has_pending_cleanup()
    }
    fn has_pending_exit(&self, session_id: &SessionId, generation: u64) -> bool {
        self.inner.has_pending_exit(session_id, generation)
    }
    fn set_permission_consumer(&mut self, consumer: PermissionConsumer) {
        self.inner.set_permission_consumer(consumer);
    }
    fn set_logger(&mut self, logger: Option<Logger>) {
        self.inner.set_logger(logger);
    }
    fn bind_session_identity(&mut self, id: &SessionId, context: LogContext) {
        self.inner.bind_session_identity(id, context);
    }
    fn subagents(&mut self) -> Option<&mut dyn SubagentObserver> {
        self.inner.subagents()
    }
    fn queue_custody(&mut self) -> Option<&mut dyn QueueCustody> {
        self.inner.queue_custody()
    }
    fn bounded_poll(&mut self) -> Option<&mut dyn BoundedPoll> {
        self.inner.bounded_poll()
    }
    fn accounted_poll(&mut self) -> Option<&mut dyn AccountedPoll> {
        self.inner.accounted_poll()
    }

    fn set_event_ready_wake(&mut self, wake: Option<AgentWake>) {
        self.inner.set_event_ready_wake(wake);
    }

    fn status(&self, session_id: &SessionId) -> AgentStatus {
        self.inner.status(session_id)
    }

    fn start(&mut self, request: AgentLaunchRequest) -> Result<AgentStartResult, AgentStartError> {
        let request = self.attach_mcp(request);
        self.inner.start(request)
    }

    fn prepare_start(
        &self,
        request: &AgentLaunchRequest,
        preparation: StartPreparation,
    ) -> Option<Result<Box<dyn Any + Send>, AgentStartError>> {
        let request = self.attach_mcp(request.clone());
        self.inner.prepare_start(&request, preparation)
    }

    fn install_start(
        &mut self,
        request: AgentLaunchRequest,
        prepared: PreparedStart,
    ) -> Result<AgentStartResult, AgentStartError> {
        let request = self.attach_mcp(request);
        self.inner.install_start(request, prepared)
    }

    fn send(
        &mut self,
        session_id: &SessionId,
        command: SessionIntent,
    ) -> Result<Receipt, AgentCommandError> {
        self.inner.send(session_id, command)
    }

    fn extension_response_typed(
        &mut self,
        session_id: &SessionId,
        response: ExtensionReply,
    ) -> Result<(), AgentCommandError> {
        self.inner.extension_response_typed(session_id, response)
    }

    fn stop(&mut self, session_id: &SessionId, timeout: Duration) -> AgentStopOutcome {
        self.inner.stop(session_id, timeout)
    }

    fn take_history_response(
        &mut self,
        session: &SessionId,
        generation: u64,
        request: &str,
    ) -> Option<AgentEnvelope> {
        self.inner
            .take_history_response(session, generation, request)
    }

    fn poll(&mut self) -> Vec<AgentEnvelope> {
        self.inner.poll()
    }
}

#[cfg(test)]
mod tests {
    //! Production wrapper composition around a recording boundary. Injected inner
    //! barrier answers establish forwarding, not native reader/reap acceptance.
    //! Stage3 supervisor controls separately exercise the actual bounded sender,
    //! reader thread, refcounts, old generation and join/drain implementation.
    use std::{
        collections::{HashMap, HashSet, VecDeque},
        sync::Mutex,
    };

    use morino_agent_protocol::{
        self as agent_protocol, AgentLaunchRequest, AgentObservation, AgentStartResult,
        ExtensionReply, ModelIdentity, NativeSessionRef, QueueCustody, Receipt, SessionIntent,
        SubagentAction, SubagentObserver, ThinkingLevel, intent::ExtensionAnswer,
    };
    use morino_api::BackendId;
    use morino_domain::session::subagents::{
        SubagentInspectionRequest,
        observation::{
            ObservationIdentity, ObservationInspectRequest, ObservationSteerRequest,
            ObservationTarget,
        },
    };
    use morino_pi as pi;

    use super::{super::execution::ExecutionReservations, *};
    use crate::runtime::AgentEnvelope;

    mod accounted_directory {
        //! The accounted directory admits its single-generation source, then refuses a
        //! mixed-generation poll before either child source is consumed.

        use std::{
            collections::VecDeque,
            num::NonZeroUsize,
            path::PathBuf,
            sync::{Arc, Mutex},
            time::Duration,
        };

        use morino_agent_protocol::{
            AccountedPoll, AccountedPollBatch, AgentCommandError, AgentDiagnostic, AgentEnvelope,
            AgentEvent, AgentFactory, AgentKey, AgentLaunchRequest, AgentObservation,
            AgentRegistration, AgentRegistry, AgentRuntimeHost, AgentStartError, AgentStartResult,
            AgentStatus, AgentStopOutcome, BoundedPoll, BoundedPollBatch, ExtensionReply, Receipt,
            SessionIntent,
        };
        use morino_agents::test_support::{Fake, Trace, fixture};
        use morino_api::ServiceId;
        use morino_domain::{RuntimeState, SessionId, SessionSummary};
        use morino_sessions::service::{
            BoundedPollFailure, RuntimeService, WorkerJob, WorkerSpawner,
        };

        use super::*;
        use crate::backend_host::execution::ExecutionReservations;

        type JobQueue = Arc<Mutex<VecDeque<WorkerJob>>>;

        /// Every synthetic envelope charges this many source bytes.
        const CHARGE: usize = 5;

        /// One child source and the independent observations made against it.
        #[derive(Default)]
        struct Source {
            builds: usize,
            starts: usize,
            ordinary_calls: usize,
            count_calls: usize,
            accounted_args: Vec<(usize, usize)>,
            queue: VecDeque<AgentEnvelope>,
        }

        #[derive(Debug, Default, Clone, PartialEq)]
        struct Snapshot {
            builds: usize,
            starts: usize,
            ordinary_calls: usize,
            count_calls: usize,
            accounted_args: Vec<(usize, usize)>,
            queue: Vec<AgentEnvelope>,
        }

        fn snapshot(source: &Arc<Mutex<Source>>) -> Snapshot {
            let source = source.lock().expect("source queue");
            Snapshot {
                builds: source.builds,
                starts: source.starts,
                ordinary_calls: source.ordinary_calls,
                count_calls: source.count_calls,
                accounted_args: source.accounted_args.clone(),
                queue: source.queue.iter().cloned().collect(),
            }
        }

        fn enqueue(source: &Arc<Mutex<Source>>, envelope: AgentEnvelope) {
            source
                .lock()
                .expect("source queue")
                .queue
                .push_back(envelope);
        }

        fn take_records(source: &mut Source, max_records: usize) -> Vec<AgentEnvelope> {
            let take = max_records.min(source.queue.len());
            source.queue.drain(..take).collect()
        }

        fn envelope(session: &SessionId, generation: u64, code: &str) -> AgentEnvelope {
            AgentEnvelope {
                session_id: session.clone(),
                generation,
                observation: AgentObservation::synthetic(),
                kind: AgentEvent::Diagnostic(AgentDiagnostic::Advisory {
                    code: code.into(),
                    detail: String::new(),
                }),
            }
        }

        fn summary(id: &SessionId, workspace_root: PathBuf) -> SessionSummary {
            SessionSummary {
                id: id.clone(),
                session_file: None,
                workspace_root,
                name: None,
                name_display: None,
                first_message: None,
                last_activity: 0,
                runtime_state: RuntimeState::Dormant,
                unread_activity: false,
            }
        }

        fn run_one(jobs: &JobQueue) -> bool {
            let job = jobs.lock().expect("job queue").pop_front();
            match job {
                Some(job) => {
                    job();
                    true
                }
                None => false,
            }
        }

        #[derive(Clone)]
        struct Factory {
            source: Arc<Mutex<Source>>,
            generation: u64,
            accounted: bool,
        }

        struct Host {
            spec: Factory,
            running: Option<SessionId>,
        }

        impl AgentFactory for Factory {
            fn host(&self) -> Box<dyn AgentRuntimeHost> {
                self.source.lock().expect("source queue").builds += 1;
                Box::new(Host {
                    spec: self.clone(),
                    running: None,
                })
            }
        }

        impl AgentRuntimeHost for Host {
            fn status(&self, session: &SessionId) -> AgentStatus {
                if self
                    .running
                    .as_ref()
                    .is_some_and(|running| running == session)
                {
                    AgentStatus::Running {
                        generation: self.spec.generation,
                    }
                } else {
                    AgentStatus::NotRunning
                }
            }

            fn start(
                &mut self,
                request: AgentLaunchRequest,
            ) -> Result<AgentStartResult, AgentStartError> {
                self.spec.source.lock().expect("source queue").starts += 1;
                self.running = Some(request.session.clone());
                Ok(AgentStartResult::new(
                    self.spec.generation,
                    crate::test_support::native_identity(&request),
                ))
            }

            fn send(
                &mut self,
                _session: &SessionId,
                _intent: SessionIntent,
            ) -> Result<Receipt, AgentCommandError> {
                unreachable!("the accounted directory scenario issues no command")
            }

            fn extension_response_typed(
                &mut self,
                _session: &SessionId,
                _reply: ExtensionReply,
            ) -> Result<(), AgentCommandError> {
                unreachable!("the accounted directory scenario issues no extension reply")
            }

            fn stop(&mut self, session: &SessionId, _timeout: Duration) -> AgentStopOutcome {
                self.running = None;
                AgentStopOutcome::NotRunning {
                    session_id: session.clone(),
                }
            }

            fn poll(&mut self) -> Vec<AgentEnvelope> {
                let mut source = self.spec.source.lock().expect("source queue");
                source.ordinary_calls += 1;
                source.queue.drain(..).collect()
            }

            fn bounded_poll(&mut self) -> Option<&mut dyn BoundedPoll> {
                Some(self)
            }

            fn accounted_poll(&mut self) -> Option<&mut dyn AccountedPoll> {
                if self.spec.accounted {
                    Some(self)
                } else {
                    None
                }
            }
        }

        impl BoundedPoll for Host {
            fn max_envelopes_per_record(&self) -> usize {
                1
            }

            fn poll(&mut self, max_records: usize) -> Vec<AgentEnvelope> {
                self.poll_with_status(max_records).envelopes
            }

            fn poll_with_status(&mut self, max_records: usize) -> BoundedPollBatch {
                if max_records == 0 {
                    return BoundedPollBatch::default();
                }
                let mut source = self.spec.source.lock().expect("source queue");
                source.count_calls += 1;
                let envelopes = take_records(&mut source, max_records);
                BoundedPollBatch {
                    envelopes,
                    drained: source.queue.is_empty(),
                }
            }
        }

        impl AccountedPoll for Host {
            fn max_envelopes_per_record(&self) -> usize {
                1
            }

            fn poll_accounted(
                &mut self,
                max_records: usize,
                max_source_bytes: usize,
            ) -> AccountedPollBatch {
                let mut source = self.spec.source.lock().expect("source queue");
                source.accounted_args.push((max_records, max_source_bytes));
                if max_records == 0 || max_source_bytes == 0 {
                    return AccountedPollBatch::default();
                }
                let take = max_records
                    .min(max_source_bytes / CHARGE)
                    .min(source.queue.len());
                let envelopes = source.queue.drain(..take).collect();
                AccountedPollBatch {
                    envelopes,
                    examined_records: take,
                    examined_source_bytes: take * CHARGE,
                    drained: source.queue.is_empty(),
                    contract_violation: false,
                    refused_head_source_bytes: None,
                }
            }
        }

        #[test]
        fn an_accounted_directory_refuses_a_mixed_generation_without_consuming_either_queue() {
            for reserved in [false, true] {
                scenario(reserved);
            }
        }

        fn scenario(reserved: bool) {
            let f = fixture();
            let first = SessionId::new("accounted-directory-first");
            let second = SessionId::new("accounted-directory-second");
            let first_source = Arc::new(Mutex::new(Source::default()));
            let second_source = Arc::new(Mutex::new(Source::default()));
            let first_factory = Factory {
                source: Arc::clone(&first_source),
                generation: 41,
                accounted: true,
            };
            let second_factory = Factory {
                source: Arc::clone(&second_source),
                generation: 57,
                accounted: false,
            };
            let first_fake = Arc::new(Fake {
                key: "first",
                saved: vec![],
                trace: Arc::new(Trace::default()),
            });
            let second_fake = Arc::new(Fake {
                key: "second",
                saved: vec![],
                trace: Arc::new(Trace::default()),
            });
            let mut registry = AgentRegistry::new();
            registry
                .register(
                    AgentRegistration::new(first_fake.clone(), Arc::new(first_factory))
                        .with_catalog(first_fake),
                )
                .unwrap();
            registry
                .register(
                    AgentRegistration::new(second_fake.clone(), Arc::new(second_factory))
                        .with_catalog(second_fake),
                )
                .unwrap();

            let mut dependencies =
                RuntimeDependencies::from_registry(registry, AgentKey::new("first")).unwrap();
            if reserved {
                dependencies = dependencies.with_reservations(ExecutionReservations::default());
            }
            let dependencies =
                dependencies.scope_agents(f.registry.clone(), f.workspace.clone(), None);
            let directory = dependencies.agent_directory().expect("scoped directory");
            directory.bind_selected(&first, Some("first")).unwrap();
            directory.bind_selected(&second, Some("second")).unwrap();

            let service_id = ServiceId {
                backend: f.workspace.backend.clone(),
                epoch: 7,
            };
            let jobs: JobQueue = Arc::new(Mutex::new(VecDeque::new()));
            let mut service = RuntimeService::with_runtime(
                service_id.clone(),
                dependencies.scoped_runtime(service_id.clone()),
                WorkerSpawner::queued(Arc::clone(&jobs)),
                f.root.join("sessions"),
            );
            service
                .enable_accounted_poll(
                    NonZeroUsize::new(4).unwrap(),
                    NonZeroUsize::new(2).unwrap(),
                    NonZeroUsize::new(64).unwrap(),
                )
                .unwrap();
            service
                .open(f.workspace.clone(), summary(&first, f.root.clone()))
                .unwrap();
            service
                .open(f.workspace.clone(), summary(&second, f.root.clone()))
                .unwrap();

            // One generation is admitted exactly once at the original allowances.
            service.ensure_runtime(&first, Default::default()).unwrap();
            assert!(run_one(&jobs), "reserved={reserved}: first start is queued");
            let first_sentinel = envelope(&first, 41, "first-sentinel");
            enqueue(&first_source, first_sentinel.clone());
            let scheduled = service.drain(Duration::ZERO);
            assert!(
                scheduled.poll_scheduled,
                "reserved={reserved}: the first start marks the accounted poll ready"
            );
            assert_eq!(jobs.lock().expect("job queue").len(), 1);
            assert!(run_one(&jobs));
            let admitted = service.drain(Duration::ZERO);
            assert!(admitted.received_events, "reserved={reserved}");
            assert_eq!(admitted.processed, 1, "reserved={reserved}");
            assert_eq!(admitted.deferred, 0, "reserved={reserved}");
            assert_eq!(
                service.test_retained_events().count(),
                1,
                "reserved={reserved}"
            );
            assert_eq!(service.bounded_poll_failure(), None);
            assert_eq!(service.take_events(), vec![first_sentinel]);
            assert_eq!(service.queued_events(), 0, "reserved={reserved}");
            let maintenance = service.drain(Duration::ZERO);
            assert!(!maintenance.poll_scheduled, "reserved={reserved}");
            assert!(jobs.lock().expect("job queue").is_empty());

            let first_baseline = snapshot(&first_source);
            let second_baseline = snapshot(&second_source);
            assert_eq!(first_baseline.builds, 1, "reserved={reserved}");
            assert_eq!(first_baseline.starts, 1, "reserved={reserved}");
            assert_eq!(first_baseline.ordinary_calls, 0, "reserved={reserved}");
            assert_eq!(first_baseline.count_calls, 0, "reserved={reserved}");
            assert_eq!(first_baseline.accounted_args, vec![(2, 64)]);
            assert!(first_baseline.queue.is_empty());
            assert_eq!(second_baseline.builds, 0, "reserved={reserved}");
            assert_eq!(second_baseline.starts, 0, "reserved={reserved}");
            assert_eq!(second_baseline.ordinary_calls, 0, "reserved={reserved}");
            assert_eq!(second_baseline.count_calls, 0, "reserved={reserved}");
            assert!(second_baseline.accounted_args.is_empty());
            assert!(second_baseline.queue.is_empty());

            // A second generation makes the directory source mixed; its poll must be
            // refused before either child queue can be touched.
            let first_a = envelope(&first, 41, "first-a");
            let first_b = envelope(&first, 41, "first-b");
            let second_a = envelope(&second, 57, "second-a");
            enqueue(&first_source, first_a.clone());
            enqueue(&first_source, first_b.clone());
            enqueue(&second_source, second_a.clone());
            service.ensure_runtime(&second, Default::default()).unwrap();
            assert!(
                run_one(&jobs),
                "reserved={reserved}: second start is queued"
            );
            assert_eq!(
                snapshot(&second_source).builds,
                1,
                "reserved={reserved}: the second host is built on its own start"
            );
            assert_eq!(snapshot(&second_source).starts, 1, "reserved={reserved}");
            assert!(service.receive_lifecycle(Duration::ZERO));
            let first_lease = service.lease(&first).expect("first lease");
            let second_lease = service.lease(&second).expect("second lease");
            assert_eq!(first_lease.generation, 41, "reserved={reserved}");
            assert_eq!(second_lease.generation, 57, "reserved={reserved}");
            assert!(jobs.lock().expect("job queue").is_empty());

            let scheduled = service.drain(Duration::ZERO);
            assert!(
                scheduled.poll_scheduled,
                "reserved={reserved}: the second start marks the mixed poll ready"
            );
            assert_eq!(jobs.lock().expect("job queue").len(), 1);
            assert!(run_one(&jobs));
            let refused = service.drain(Duration::ZERO);
            assert!(!refused.received_events, "reserved={reserved}");
            assert_eq!(refused.processed, 0, "reserved={reserved}");
            assert_eq!(refused.deferred, 0, "reserved={reserved}");
            assert!(!refused.poll_scheduled, "reserved={reserved}");
            assert_eq!(service.queued_events(), 0, "reserved={reserved}");
            assert_eq!(service.test_retained_events().count(), 0);
            assert_eq!(
                service.bounded_poll_failure(),
                Some(&BoundedPollFailure::Unsupported)
            );

            let first_after = snapshot(&first_source);
            assert_eq!(
                first_after.builds, first_baseline.builds,
                "reserved={reserved}"
            );
            assert_eq!(
                first_after.starts, first_baseline.starts,
                "reserved={reserved}"
            );
            assert_eq!(
                first_after.ordinary_calls, first_baseline.ordinary_calls,
                "reserved={reserved}"
            );
            assert_eq!(
                first_after.count_calls, first_baseline.count_calls,
                "reserved={reserved}"
            );
            assert_eq!(
                first_after.accounted_args, first_baseline.accounted_args,
                "reserved={reserved}: no second accounted execution"
            );
            assert_eq!(first_after.queue, vec![first_a, first_b]);
            let second_after = snapshot(&second_source);
            assert_eq!(
                second_after.builds,
                second_baseline.builds + 1,
                "reserved={reserved}"
            );
            assert_eq!(
                second_after.starts,
                second_baseline.starts + 1,
                "reserved={reserved}"
            );
            assert_eq!(
                second_after.ordinary_calls, second_baseline.ordinary_calls,
                "reserved={reserved}"
            );
            assert_eq!(
                second_after.count_calls, second_baseline.count_calls,
                "reserved={reserved}"
            );
            assert_eq!(
                second_after.accounted_args, second_baseline.accounted_args,
                "reserved={reserved}"
            );
            assert_eq!(second_after.queue, vec![second_a]);

            // The refusal is stable: no explicit or drained request can schedule work,
            // and neither lease, failure, queue nor fallback counter changes.
            for round in 0..3 {
                assert!(
                    !service.request_poll(),
                    "reserved={reserved}: the refusal blocks an explicit poll in round {round}"
                );
                assert!(
                    jobs.lock().expect("job queue").is_empty(),
                    "reserved={reserved}: round {round} queued a poll job"
                );
                let idle = service.drain(Duration::ZERO);
                assert!(
                    !idle.poll_scheduled,
                    "reserved={reserved}: round {round} scheduled a poll"
                );
                assert!(jobs.lock().expect("job queue").is_empty());
                assert_eq!(
                    service.bounded_poll_failure(),
                    Some(&BoundedPollFailure::Unsupported)
                );
                assert_eq!(service.lease(&first), Some(first_lease.clone()));
                assert_eq!(service.lease(&second), Some(second_lease.clone()));
                assert_eq!(service.test_retained_events().count(), 0);
            }
            assert_eq!(snapshot(&first_source), first_after, "reserved={reserved}");
            assert_eq!(
                snapshot(&second_source),
                second_after,
                "reserved={reserved}"
            );
        }
    }
    mod accounted_process {
        //! A real child process proves the accounted byte ceiling crosses the native
        //! supervisor boundary: the head record is refused whole, then re-enabled with
        //! exactly its charged source bytes, and its fanout is retained as one pair.

        use std::{
            collections::VecDeque,
            fs::Permissions,
            num::NonZeroUsize,
            sync::{Arc, Mutex},
            time::{Duration, Instant},
        };

        use morino_agent_protocol::AgentEvent;
        use morino_api::{BackendId, ServiceId, WorkspaceKey};
        use morino_domain::{
            RuntimeState, SessionSummary, session::event::SessionEvent, workspace::WorkspaceId,
        };
        use morino_sessions::service::{
            BoundedPollFailure, RoutedExecutionEvent, RuntimeService, WorkerJob, WorkerSpawner,
        };

        use super::*;
        use crate::backend_host::execution::ExecutionReservations;

        type JobQueue = Arc<Mutex<VecDeque<WorkerJob>>>;

        /// One static ASCII record whose CRLF line charge is `len() - 1`.
        const TOOL_START_LINE: &str = concat!(
            r#"{"type":"tool_execution_start","toolCallId":"tool-accounted","toolName":"read","#,
            r#""args":{"path":"/tmp/accounted","padding":"#,
            r#""0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef"#,
            r#"0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef"#,
            r#""}}"#,
        );

        #[test]
        fn a_real_child_refuses_the_charged_head_then_delivers_it_as_one_preserved_pair() {
            for reserved in [false, true] {
                accounted_process(reserved);
            }
        }

        fn accounted_process(reserved: bool) {
            use std::os::unix::fs::PermissionsExt as _;

            let root = tempfile::tempdir().unwrap();
            let script_path = root.path().join("accounted-runtime");
            let tool_record = format!("{TOOL_START_LINE}\r\n");
            let charge = tool_record.len() - 1;
            let id = SessionId::new("accounted-process");
            let session_file = root.path().join("native.jsonl");
            let script = r#"#!/usr/bin/env python3
import sys, json
command = json.loads(sys.stdin.readline())
assert command['type'] == 'get_state'
sys.stdout.buffer.write(__TOOL_START__.encode('ascii'))
sys.stdout.buffer.write(b'\r\n')
sys.stdout.buffer.write(b'{"type":"agent_start"}\n')
sys.stdout.buffer.flush()
reply = {'type': 'response', 'id': command['id'], 'success': True, 'data': {'sessionId': __SESSION_ID__, 'sessionFile': __SESSION_FILE__}}
sys.stdout.buffer.write(json.dumps(reply).encode('ascii'))
sys.stdout.buffer.write(b'\n')
sys.stdout.buffer.flush()
for _ in sys.stdin: pass
"#
            .replace("__TOOL_START__", &serde_json::to_string(TOOL_START_LINE).unwrap())
            .replace("__SESSION_ID__", &serde_json::to_string(&id.0).unwrap())
            .replace(
                "__SESSION_FILE__",
                &serde_json::to_string(&session_file).unwrap(),
            );
            std::fs::write(&script_path, script).unwrap();
            std::fs::set_permissions(&script_path, Permissions::from_mode(0o755)).unwrap();

            let mut policy = RuntimeDependencies::new(
                move || {
                    Box::new(morino_pi::process::RuntimeSupervisor::new(
                        script_path.clone(),
                    ))
                },
                Arc::new(|_| Err("unused offline reader".into())),
            );
            if reserved {
                policy = policy.with_reservations(ExecutionReservations::default());
            }
            let service_id = ServiceId {
                backend: BackendId::parse("accounted-process").unwrap(),
                epoch: 7,
            };
            let jobs: JobQueue = Arc::new(Mutex::new(VecDeque::new()));
            let mut service = RuntimeService::with_runtime(
                service_id.clone(),
                policy.scoped_runtime(service_id.clone()),
                WorkerSpawner::queued(Arc::clone(&jobs)),
                root.path().join("sessions"),
            );
            let capacity = NonZeroUsize::new(4).unwrap();
            let records = NonZeroUsize::new(2).unwrap();
            service
                .enable_accounted_poll(capacity, records, NonZeroUsize::new(charge - 1).unwrap())
                .expect("byte-short allowance configured before the session");

            let workspace = WorkspaceKey {
                backend: service_id.backend.clone(),
                workspace: WorkspaceId::parse("accounted-process").unwrap(),
            };
            let summary = SessionSummary {
                id: id.clone(),
                session_file: None,
                workspace_root: root.path().to_path_buf(),
                name: None,
                name_display: None,
                first_message: None,
                last_activity: 0,
                runtime_state: RuntimeState::Dormant,
                unread_activity: false,
            };
            service.open(workspace, summary).unwrap();
            service.ensure_runtime(&id, Default::default()).unwrap();

            // The native start waits for the correlated identity reply before returning,
            // so the two earlier records are already deferred when this phase begins.
            run_jobs(&jobs);
            let scheduled = service.drain(Duration::from_millis(50));
            assert!(scheduled.poll_scheduled, "reserved={reserved}");
            run_jobs(&jobs);
            let refused = service.drain(Duration::from_millis(50));
            assert!(!refused.received_events, "reserved={reserved}");
            assert_eq!(refused.processed, 0, "reserved={reserved}");
            assert_eq!(service.queued_events(), 0, "reserved={reserved}");
            assert_eq!(
                service.bounded_poll_failure(),
                Some(&BoundedPollFailure::AccountedOversizedHead {
                    limit: charge - 1,
                    required_source_bytes: charge,
                }),
                "reserved={reserved}: the whole head cannot fit this configuration"
            );
            assert!(
                !refused.needs_frame,
                "reserved={reserved}: the latched failure leaves no maintenance frame"
            );
            assert!(
                !refused.poll_scheduled,
                "the claim owns the maintenance turn"
            );
            assert!(
                !service.request_poll(),
                "reserved={reserved}: the latched failure cannot retry without reconfiguration"
            );
            assert!(
                jobs.lock().unwrap().is_empty(),
                "reserved={reserved}: no retry job is scheduled after maintenance"
            );

            service
                .enable_accounted_poll(capacity, records, NonZeroUsize::new(charge).unwrap())
                .expect("exact byte allowance re-enabled after the maintenance turn");
            assert_eq!(service.bounded_poll_failure(), None);
            let lease = service.lease(&id).expect("attached generation");

            for _ in 0..24 {
                if service.drain(Duration::from_millis(50)).received_events {
                    break;
                }
                run_jobs(&jobs);
            }
            let pair: Vec<_> = service.test_retained_events().cloned().collect();
            assert_eq!(
                pair.len(),
                2,
                "reserved={reserved}: one ToolStart fans into exactly one pair"
            );
            assert!(
                pair.iter()
                    .all(|event| event.session_id == id && event.generation == lease.generation)
            );
            assert!(
                pair[0].observation.is_stdout() && pair[1].observation.is_stdout(),
                "reserved={reserved}: both pair events retain the stdout observation"
            );
            assert_eq!(
                pair[0].observation, pair[1].observation,
                "reserved={reserved}: the fanout shares the source observation"
            );
            assert!(
                matches!(
                    pair[0].kind,
                    AgentEvent::Session(SessionEvent::ToolStart { .. })
                ),
                "reserved={reserved}: ToolStart is first"
            );
            assert!(
                matches!(
                    pair[1].kind,
                    AgentEvent::Session(SessionEvent::ToolPresentationUpdated { .. })
                ),
                "reserved={reserved}: ToolPresentationUpdated follows"
            );

            assert!(
                service
                    .try_take_event(|_| Err("refuse the retained head"))
                    .is_err(),
                "reserved={reserved}"
            );
            assert!(
                !service.request_poll(),
                "reserved={reserved}: retained originals block a second poll"
            );
            assert_eq!(
                service.test_retained_events().cloned().collect::<Vec<_>>(),
                pair,
                "reserved={reserved}: a refused admission keeps originals unchanged"
            );
            for event in service.take_events() {
                assert!(
                    matches!(
                        service.route_event(event),
                        RoutedExecutionEvent::Delivered(_)
                    ),
                    "reserved={reserved}: the retained pair routes in order"
                );
            }

            for _ in 0..24 {
                if service.drain(Duration::from_millis(50)).received_events {
                    break;
                }
                run_jobs(&jobs);
            }
            let second: Vec<_> = service.take_events();
            assert_eq!(
                second.len(),
                1,
                "reserved={reserved}: exactly the remaining AgentStart"
            );
            assert_eq!(
                second[0].kind,
                AgentEvent::Session(SessionEvent::AgentStart),
                "reserved={reserved}: the original AgentStart crosses unchanged"
            );
            assert!(
                second[0].observation.is_stdout(),
                "reserved={reserved}: AgentStart keeps its stdout observation"
            );
            assert_ne!(
                second[0].observation, pair[0].observation,
                "reserved={reserved}: the second receipt has its own observation"
            );
            assert!(matches!(
                service.route_event(second[0].clone()),
                RoutedExecutionEvent::Delivered(_)
            ));

            service.drain(Duration::from_millis(50));
            assert_eq!(service.queued_events(), 0, "reserved={reserved}");
            assert_eq!(
                service.test_retained_events().count(),
                0,
                "reserved={reserved}: no duplicate or retained receipt"
            );
            let settled_at = Instant::now();
            service
                .note_settled(&lease, settled_at)
                .expect("routed receipts leave no semantic work");
            assert!(
                service.settled_idle_candidate(
                    &id,
                    settled_at + Duration::from_millis(1),
                    Duration::ZERO
                ),
                "reserved={reserved}: the accounted session reached idle"
            );

            service.stop_generation(id.clone(), lease.generation);
            for _ in 0..24 {
                let drain = service.drain(Duration::from_millis(50));
                assert_eq!(
                    service.queued_events(),
                    0,
                    "explicit Pi stop uses the lifecycle receipt"
                );
                if !drain.needs_frame && !drain.poll_scheduled && jobs.lock().unwrap().is_empty() {
                    break;
                }
                run_jobs(&jobs);
            }
            assert_eq!(
                service.generation(&id),
                None,
                "reserved={reserved}: the real child's generation detached"
            );
            assert!(service.lease(&id).is_none(), "reserved={reserved}");
            assert_eq!(
                service.test_observe_stop(&lease).unwrap().result,
                Some(Ok(()))
            );
            assert_eq!(service.bounded_poll_failure(), None);
            assert!(jobs.lock().unwrap().is_empty(), "reserved={reserved}");
        }

        fn run_jobs(jobs: &JobQueue) {
            loop {
                let Some(job) = jobs.lock().unwrap().pop_front() else {
                    break;
                };
                job();
            }
        }
    }
    mod bounded_poll {
        //! Bounded-port forwarding through the real boxed and reservation-wrapped
        //! dependencies. The fixture isolates the neutral forwarding seam: it does not
        //! claim physical Pi reader, reap, provider or daemon behavior, and it does not
        //! prove the B5 intake issue.
        use std::{
            collections::VecDeque,
            path::Path,
            sync::{Arc, Mutex},
        };

        use morino_agent_protocol::{
            AccountedPoll, AccountedPollBatch, AgentDiagnostic, AgentEvent, AgentLaunchRequest,
            AgentObservation, AgentRuntimeHost, AgentStartError, AgentStartResult, BoundedPoll,
            BoundedPollBatch, ExtensionReply, Receipt, SessionIntent,
        };
        use morino_api::BackendId;

        use super::*;
        use crate::{backend_host::execution::ExecutionReservations, runtime::AgentEnvelope};

        struct Trace {
            available: bool,
            max_envelopes: usize,
            bounded_acquires: usize,
            bounded_polls: usize,
            zero_polls: usize,
            ordinary_polls: usize,
            max_records: Vec<usize>,
            drained: bool,
            frames: VecDeque<AgentEnvelope>,
            accounted_available: bool,
            accounted_max_envelopes: usize,
            accounted_acquires: usize,
            accounted_polls: usize,
            accounted_zero_polls: usize,
            accounted_usage: Vec<(usize, usize)>,
            accounted_examined_records: usize,
            accounted_source_bytes: usize,
            accounted_drained: bool,
            accounted_violation: bool,
        }

        impl Trace {
            fn new(available: bool, max_envelopes: usize, frames: Vec<AgentEnvelope>) -> Self {
                Self {
                    available,
                    max_envelopes,
                    bounded_acquires: 0,
                    bounded_polls: 0,
                    zero_polls: 0,
                    ordinary_polls: 0,
                    max_records: Vec::new(),
                    drained: false,
                    frames: frames.into(),
                    accounted_available: true,
                    accounted_max_envelopes: 1,
                    accounted_acquires: 0,
                    accounted_polls: 0,
                    accounted_zero_polls: 0,
                    accounted_usage: Vec::new(),
                    accounted_examined_records: 1,
                    accounted_source_bytes: 5,
                    accounted_drained: false,
                    accounted_violation: false,
                }
            }
        }

        struct BoundedRuntime(Arc<Mutex<Trace>>);

        impl BoundedRuntime {
            fn envelope(session: &SessionId, generation: u64, kind: AgentEvent) -> AgentEnvelope {
                AgentEnvelope {
                    session_id: session.clone(),
                    generation,
                    observation: AgentObservation::synthetic(),
                    kind,
                }
            }
        }

        impl AgentRuntimeHost for BoundedRuntime {
            fn status(&self, _: &SessionId) -> AgentStatus {
                AgentStatus::NotRunning
            }
            fn start(
                &mut self,
                request: AgentLaunchRequest,
            ) -> std::result::Result<AgentStartResult, AgentStartError> {
                let native = crate::test_support::native_identity(&request);
                Ok(AgentStartResult::new(41, native))
            }
            fn send(
                &mut self,
                _: &SessionId,
                _: SessionIntent,
            ) -> std::result::Result<Receipt, AgentCommandError> {
                unreachable!("bounded forwarding does not send")
            }
            fn extension_response_typed(
                &mut self,
                _: &SessionId,
                _: ExtensionReply,
            ) -> std::result::Result<(), AgentCommandError> {
                unreachable!("bounded forwarding does not answer extensions")
            }
            fn stop(&mut self, _: &SessionId, _: Duration) -> AgentStopOutcome {
                unreachable!("bounded forwarding does not stop")
            }
            fn poll(&mut self) -> Vec<AgentEnvelope> {
                let mut trace = self.0.lock().unwrap();
                trace.ordinary_polls += 1;
                trace.frames.drain(..).collect()
            }
            fn bounded_poll(&mut self) -> Option<&mut dyn BoundedPoll> {
                let available = {
                    let mut trace = self.0.lock().unwrap();
                    trace.bounded_acquires += 1;
                    trace.available
                };
                if available { Some(self) } else { None }
            }
            fn accounted_poll(&mut self) -> Option<&mut dyn AccountedPoll> {
                let available = {
                    let mut trace = self.0.lock().unwrap();
                    trace.accounted_acquires += 1;
                    trace.accounted_available
                };
                if available { Some(self) } else { None }
            }
        }

        impl BoundedPoll for BoundedRuntime {
            fn max_envelopes_per_record(&self) -> usize {
                self.0.lock().unwrap().max_envelopes
            }

            fn poll(&mut self, max_records: usize) -> Vec<AgentEnvelope> {
                self.poll_with_status(max_records).envelopes
            }

            fn poll_with_status(&mut self, max_records: usize) -> BoundedPollBatch {
                let mut trace = self.0.lock().unwrap();
                trace.bounded_polls += 1;
                trace.max_records.push(max_records);
                if max_records == 0 {
                    trace.zero_polls += 1;
                    return BoundedPollBatch::default();
                }
                let take = max_records
                    .saturating_mul(trace.max_envelopes)
                    .min(trace.frames.len());
                BoundedPollBatch {
                    envelopes: trace.frames.drain(..take).collect(),
                    drained: trace.drained,
                }
            }
        }

        impl AccountedPoll for BoundedRuntime {
            fn max_envelopes_per_record(&self) -> usize {
                self.0.lock().unwrap().accounted_max_envelopes
            }

            fn poll_accounted(
                &mut self,
                max_records: usize,
                max_source_bytes: usize,
            ) -> AccountedPollBatch {
                let mut trace = self.0.lock().unwrap();
                trace.accounted_polls += 1;
                trace.accounted_usage.push((max_records, max_source_bytes));
                if max_records == 0 || max_source_bytes == 0 {
                    trace.accounted_zero_polls += 1;
                    return AccountedPollBatch::default();
                }
                let take = max_records
                    .saturating_mul(trace.accounted_max_envelopes)
                    .min(trace.frames.len());
                AccountedPollBatch {
                    envelopes: trace.frames.drain(..take).collect(),
                    examined_records: trace.accounted_examined_records,
                    examined_source_bytes: trace.accounted_source_bytes,
                    drained: trace.accounted_drained,
                    contract_violation: trace.accounted_violation,
                    refused_head_source_bytes: None,
                }
            }
        }

        fn dependencies(
            trace: &Arc<Mutex<Trace>>,
            constructions: &Arc<Mutex<usize>>,
        ) -> RuntimeDependencies {
            let source = Arc::clone(trace);
            let builds = Arc::clone(constructions);
            RuntimeDependencies::new(
                move || {
                    *builds.lock().unwrap() += 1;
                    Box::new(BoundedRuntime(Arc::clone(&source)))
                },
                Arc::new(|_| Err("unused offline reader".into())),
            )
        }

        fn request(session: &SessionId, workspace: &Path) -> AgentLaunchRequest {
            AgentLaunchRequest {
                fresh_membership_epoch: None,
                session: session.clone(),
                workspace: workspace.to_path_buf(),
                storage_root: Some(workspace.to_path_buf()),
                resume: None,
                selection: RecordedSelection::default(),
                mcp_servers: Vec::new(),
            }
        }

        fn advisories(session: &SessionId, generation: u64) -> Vec<AgentEnvelope> {
            ["first", "second", "third", "fourth", "fifth"]
                .into_iter()
                .map(|code| {
                    BoundedRuntime::envelope(
                        session,
                        generation,
                        AgentEvent::Diagnostic(AgentDiagnostic::Advisory {
                            code: code.to_owned(),
                            detail: String::new(),
                        }),
                    )
                })
                .collect()
        }

        #[test]
        fn boxed_adapter_forwards_some_multiplier_and_reacquires_capability_changes() {
            let session = SessionId::new("boxed-bounded");
            let original = advisories(&session, 41);
            let trace = Arc::new(Mutex::new(Trace::new(true, 2, original.clone())));
            let constructions = Arc::new(Mutex::new(0));
            let dependencies = dependencies(&trace, &constructions);
            assert_eq!(*constructions.lock().unwrap(), 0, "factory stays lazy");
            let mut runtime = dependencies.runtime();
            assert_eq!(*constructions.lock().unwrap(), 1);

            {
                let port = runtime.bounded_poll().expect("supported bounded port");
                assert_eq!(port.max_envelopes_per_record(), 2);
                assert_eq!(
                    port.poll(2),
                    original[..4].to_vec(),
                    "the first quota is forwarded"
                );
                assert!(port.poll(0).is_empty(), "zero returns no envelopes");
            }
            {
                let trace = trace.lock().unwrap();
                assert_eq!(trace.max_records, vec![2, 0], "exact source-record quotas");
                assert_eq!(trace.bounded_polls, 2);
                assert_eq!(trace.zero_polls, 1);
                assert_eq!(trace.ordinary_polls, 0, "no unbounded fallback");
                assert_eq!(
                    trace.frames.iter().cloned().collect::<Vec<_>>(),
                    original[4..].to_vec()
                );
            }
            assert_eq!(
                *constructions.lock().unwrap(),
                1,
                "bounded forwarding constructs no host"
            );

            trace.lock().unwrap().available = false;
            assert!(
                runtime.bounded_poll().is_none(),
                "unsupported source propagates None"
            );
            {
                let trace = trace.lock().unwrap();
                assert_eq!(trace.bounded_polls, 2, "None performs no underlying poll");
                assert_eq!(trace.ordinary_polls, 0);
            }
            assert_eq!(*constructions.lock().unwrap(), 1);

            {
                let mut trace = trace.lock().unwrap();
                trace.available = true;
                trace.max_envelopes = 3;
            }
            let port = runtime.bounded_poll().expect("reacquired bounded port");
            assert_eq!(
                port.max_envelopes_per_record(),
                3,
                "reacquisition reflects the new multiplier"
            );
            assert_eq!(
                port.poll(1),
                original[4..].to_vec(),
                "remaining envelope returned on reacquire"
            );
        }

        #[test]
        fn bounded_prefix_then_ordinary_poll_reproduces_the_original_sequence() {
            let directory = tempfile::tempdir().unwrap();
            let session = SessionId::new("bounded-prefix");
            let original = advisories(&session, 41);

            for reserved in [false, true] {
                let trace = Arc::new(Mutex::new(Trace::new(true, 2, original.clone())));
                let constructions = Arc::new(Mutex::new(0));
                let dependencies = if reserved {
                    dependencies(&trace, &constructions)
                        .with_reservations(ExecutionReservations::default())
                } else {
                    dependencies(&trace, &constructions)
                };
                let mut runtime = if reserved {
                    let service = morino_service::try_allocate_service_id(
                        BackendId::parse("bounded-composition").unwrap(),
                    )
                    .unwrap();
                    dependencies.scoped_runtime(service)
                } else {
                    dependencies.runtime()
                };
                assert_eq!(
                    runtime
                        .start(request(&session, directory.path()))
                        .unwrap()
                        .generation,
                    41
                );
                let prefix = runtime
                    .bounded_poll()
                    .expect("supported bounded port")
                    .poll(2);
                assert_eq!(prefix, original[..4].to_vec());
                let zero = runtime
                    .bounded_poll()
                    .expect("reacquired bounded port")
                    .poll(0);
                assert!(zero.is_empty(), "zero poll leaves the sequence untouched");
                let rest = runtime.poll();
                let combined: Vec<_> = prefix.into_iter().chain(zero).chain(rest).collect();
                assert_eq!(
                    combined, original,
                    "bounded prefix plus ordinary poll preserves every envelope and observation"
                );
                assert_eq!(trace.lock().unwrap().ordinary_polls, 1);
            }
        }

        #[test]
        fn boxed_adapter_forwards_explicit_status_rather_than_output_shape() {
            let session = SessionId::new("boxed-status");
            let trace = Arc::new(Mutex::new(Trace::new(true, 2, advisories(&session, 41))));
            trace.lock().unwrap().drained = true;
            let constructions = Arc::new(Mutex::new(0));
            let mut runtime = dependencies(&trace, &constructions).runtime();

            let batch = runtime
                .bounded_poll()
                .expect("supported bounded port")
                .poll_with_status(1);
            assert_eq!(batch.envelopes.len(), 2);
            assert!(batch.drained, "true status crosses the boxed adapter");

            trace.lock().unwrap().drained = false;
            let batch = runtime
                .bounded_poll()
                .expect("supported bounded port")
                .poll_with_status(1);
            assert_eq!(batch.envelopes.len(), 2);
            assert!(
                !batch.drained,
                "a nonempty batch does not imply exhaustion proof"
            );
        }

        #[test]
        fn boxed_adapter_forwards_accounted_allowances_result_and_reacquires_capability() {
            let session = SessionId::new("boxed-accounted");
            let original = advisories(&session, 41);
            let trace = Arc::new(Mutex::new(Trace::new(true, 2, original.clone())));
            {
                let mut trace = trace.lock().unwrap();
                trace.accounted_max_envelopes = 3;
                trace.accounted_examined_records = 2;
                trace.accounted_source_bytes = 9;
                trace.accounted_drained = true;
            }
            let constructions = Arc::new(Mutex::new(0));
            let mut runtime = dependencies(&trace, &constructions).runtime();

            let batch = runtime
                .accounted_poll()
                .expect("supported accounted port")
                .poll_accounted(2, 11);
            assert_eq!(
                batch.envelopes, original,
                "envelopes pass through unchanged"
            );
            assert_eq!(batch.examined_records, 2);
            assert_eq!(batch.examined_source_bytes, 9);
            assert!(batch.drained);
            assert!(!batch.contract_violation);
            {
                let trace = trace.lock().unwrap();
                assert_eq!(trace.accounted_usage, vec![(2, 11)], "exact allowances");
                assert_eq!(trace.accounted_polls, 1);
                assert_eq!(trace.accounted_zero_polls, 0);
                assert_eq!(trace.ordinary_polls, 0, "no unbounded fallback");
            }

            let zero_records = runtime
                .accounted_poll()
                .expect("supported accounted port")
                .poll_accounted(0, 11);
            let zero_bytes = runtime
                .accounted_poll()
                .expect("supported accounted port")
                .poll_accounted(2, 0);
            for zero in [zero_records, zero_bytes] {
                assert!(zero.envelopes.is_empty());
                assert_eq!(zero.examined_records, 0);
                assert_eq!(zero.examined_source_bytes, 0);
                assert!(!zero.drained);
                assert!(!zero.contract_violation);
            }
            assert_eq!(
                trace.lock().unwrap().accounted_zero_polls,
                2,
                "the boxed adapter forwards zero allowances directly"
            );
            assert_eq!(*constructions.lock().unwrap(), 1);

            trace.lock().unwrap().accounted_available = false;
            assert!(
                runtime.accounted_poll().is_none(),
                "unsupported source propagates None"
            );
            assert_eq!(trace.lock().unwrap().accounted_polls, 3);

            {
                let mut trace = trace.lock().unwrap();
                trace.accounted_available = true;
                trace.accounted_max_envelopes = 4;
                trace.accounted_violation = true;
                trace.accounted_drained = false;
            }
            let port = runtime.accounted_poll().expect("reacquired accounted port");
            assert_eq!(
                port.max_envelopes_per_record(),
                4,
                "reacquisition reflects the new accounted multiplier"
            );
            let marked = port.poll_accounted(1, 12);
            assert!(
                marked.contract_violation,
                "the marker crosses the boxed adapter"
            );
            assert!(!marked.drained);
            assert_eq!(marked.examined_records, 2);
            assert_eq!(marked.examined_source_bytes, 9);
            assert_eq!(trace.lock().unwrap().accounted_usage.last(), Some(&(1, 12)));
        }

        #[test]
        fn reserved_runtime_forwards_accounted_multiplier_result_and_refuses_absence_or_zero() {
            let session = SessionId::new("reserved-accounted");
            let original = advisories(&session, 41);
            let trace = Arc::new(Mutex::new(Trace::new(true, 2, original.clone())));
            {
                let mut trace = trace.lock().unwrap();
                trace.accounted_max_envelopes = 3;
                trace.accounted_examined_records = 2;
                trace.accounted_source_bytes = 7;
                trace.accounted_drained = true;
            }
            let constructions = Arc::new(Mutex::new(0));
            let dependencies = dependencies(&trace, &constructions)
                .with_reservations(ExecutionReservations::default());
            let service = morino_service::try_allocate_service_id(
                BackendId::parse("accounted-composition").unwrap(),
            )
            .unwrap();
            let mut runtime = dependencies.scoped_runtime(service);
            assert_eq!(
                runtime
                    .bounded_poll()
                    .expect("count-only availability stays independent")
                    .max_envelopes_per_record(),
                2
            );

            trace.lock().unwrap().accounted_available = false;
            assert!(runtime.accounted_poll().is_none());
            {
                let mut trace = trace.lock().unwrap();
                trace.accounted_available = true;
                trace.accounted_max_envelopes = 0;
            }
            assert!(
                runtime.accounted_poll().is_none(),
                "zero fanout refuses the reserved port"
            );
            assert_eq!(trace.lock().unwrap().accounted_polls, 0);

            trace.lock().unwrap().accounted_max_envelopes = 3;
            let batch = runtime
                .accounted_poll()
                .expect("reacquired reserved accounted port")
                .poll_accounted(2, 11);
            assert_eq!(batch.envelopes, original);
            assert_eq!(batch.examined_records, 2);
            assert_eq!(batch.examined_source_bytes, 7);
            assert!(batch.drained);
            assert!(!batch.contract_violation);
            assert_eq!(trace.lock().unwrap().accounted_usage, vec![(2, 11)]);
            assert_eq!(*constructions.lock().unwrap(), 1);
        }
    }
    mod cleanup {
        //! Real directory cleanup must survive boxed/reserved service composition.
        use std::{
            num::NonZeroUsize,
            sync::atomic::{AtomicBool, AtomicUsize, Ordering},
        };

        use morino_agent_protocol::{
            AgentCommandError, AgentEnvelope, AgentFactory, AgentKey, AgentLaunchRequest,
            AgentRegistration, AgentRegistry, AgentRuntimeHost, AgentStartError, AgentStartResult,
            AgentStatus, AgentStopOutcome, BoundedPoll, BoundedPollBatch, ExtensionReply,
            NativeSessionIdentity, NativeSessionRef, QueueCustody, Receipt, SessionIntent,
        };
        use morino_api::{BackendId, WorkspaceKey};
        use morino_sessions::{WorkerSpawner, service::RuntimeService};

        use super::{super::super::execution::ExecutionReservations, *};
        use crate::{
            persistence::{SessionBinding, SplitStorePaths},
            workspaces::WorkspaceRegistryAdapter,
        };

        #[derive(Default)]
        struct CleanupState {
            stopped: AtomicBool,
            drained: AtomicBool,
            stops: AtomicUsize,
            pins: AtomicUsize,
            before_ready: Mutex<Option<Box<dyn FnOnce() + Send>>>,
        }
        struct Factory(Arc<CleanupState>);
        impl AgentFactory for Factory {
            fn host(&self) -> Box<dyn AgentRuntimeHost> {
                Box::new(Child {
                    state: self.0.clone(),
                    generation: None,
                })
            }
        }
        struct Child {
            state: Arc<CleanupState>,
            generation: Option<u64>,
        }
        impl AgentRuntimeHost for Child {
            fn status(&self, _: &SessionId) -> AgentStatus {
                match self.generation {
                    Some(generation) if !self.state.stopped.load(Ordering::SeqCst) => {
                        AgentStatus::Running { generation }
                    }
                    _ => AgentStatus::NotRunning,
                }
            }
            fn start(
                &mut self,
                request: AgentLaunchRequest,
            ) -> Result<AgentStartResult, AgentStartError> {
                self.generation = Some(1);
                self.state.before_ready.lock().unwrap().take().unwrap()();
                Ok(AgentStartResult::new(
                    1,
                    NativeSessionIdentity::new(
                        SessionId::new("created-native"),
                        NativeSessionRef::file(request.workspace.join("created.jsonl")),
                    ),
                ))
            }
            fn send(
                &mut self,
                _: &SessionId,
                _: SessionIntent,
            ) -> Result<Receipt, AgentCommandError> {
                panic!("failed startup cannot send")
            }
            fn extension_response_typed(
                &mut self,
                _: &SessionId,
                _: ExtensionReply,
            ) -> Result<(), AgentCommandError> {
                panic!("no extension")
            }
            fn stop(&mut self, id: &SessionId, _: Duration) -> AgentStopOutcome {
                self.state.stops.fetch_add(1, Ordering::SeqCst);
                AgentStopOutcome::TimedOut {
                    session_id: id.clone(),
                    generation: 1,
                }
            }
            fn poll(&mut self) -> Vec<AgentEnvelope> {
                Vec::new()
            }
            fn bounded_poll(&mut self) -> Option<&mut dyn BoundedPoll> {
                Some(self)
            }
            fn queue_custody(&mut self) -> Option<&mut dyn QueueCustody> {
                Some(self)
            }
        }
        impl BoundedPoll for Child {
            fn max_envelopes_per_record(&self) -> usize {
                1
            }
            fn poll(&mut self, _: usize) -> Vec<AgentEnvelope> {
                Vec::new()
            }
            fn poll_with_status(&mut self, quota: usize) -> BoundedPollBatch {
                if quota == 0 {
                    return BoundedPollBatch::default();
                }
                BoundedPollBatch {
                    envelopes: Vec::new(),
                    drained: true,
                }
            }
        }
        impl QueueCustody for Child {
            fn reserve(&mut self, _: &SessionId, generation: u64) -> bool {
                if self.generation != Some(generation) {
                    return false;
                }
                self.state.pins.fetch_add(1, Ordering::SeqCst);
                true
            }
            fn drained(&mut self, _: &SessionId, generation: u64) -> bool {
                self.generation == Some(generation)
                    && self.state.drained.load(Ordering::SeqCst)
                    && self.state.pins.load(Ordering::SeqCst) > 0
            }
            fn release(&mut self, _: &SessionId, _: u64) {
                assert_eq!(self.state.pins.fetch_sub(1, Ordering::SeqCst), 1);
            }
        }

        #[test]
        fn failed_fresh_start_blocks_service_retirement_until_physical_cleanup() {
            for reserved in [false, true] {
                for bounded in [false, true] {
                    let root = tempfile::tempdir().unwrap();
                    let root = root.path().canonicalize().unwrap();
                    let backend = BackendId::parse("failed-start-cleanup").unwrap();
                    let store = WorkspaceRegistryAdapter::open_or_init(
                        SplitStorePaths::new(root.join("store")),
                        "cleanup-generation",
                        backend.clone(),
                    )
                    .unwrap();
                    store
                        .register_project(root.clone(), "cleanup".into(), None)
                        .unwrap();
                    let project = store.snapshot().projects[0].id.clone();
                    let definition = store.allocate_placeholder_workspace(&project).unwrap();
                    let workspace = WorkspaceKey {
                        backend: backend.clone(),
                        workspace: definition.id,
                    };
                    let id = SessionId::new("failed-fresh");
                    let (_, epoch) = store
                        .bind_session_launch(&workspace.workspace, id.clone(), Some("pi"), "pi")
                        .unwrap();
                    let competing = SessionBinding::new(
                        id.clone(),
                        workspace.workspace.clone(),
                        AgentKey::new("pi"),
                        NativeSessionIdentity::new(
                            SessionId::new("competing"),
                            NativeSessionRef::file(root.join("competing.jsonl")),
                        ),
                    );
                    let state = Arc::new(CleanupState::default());
                    let conflict_store = store.clone();
                    *state.before_ready.lock().unwrap() = Some(Box::new(move || {
                        conflict_store
                            .confirm_session_launch(competing, epoch)
                            .unwrap()
                    }));
                    let mut agents = AgentRegistry::new();
                    agents
                        .register(
                            AgentRegistration::new(
                                Arc::new(morino_pi::test_support::FixtureProfile),
                                Arc::new(Factory(state.clone())),
                            )
                            .with_catalog(Arc::new(
                                morino_pi::agent::catalog::PiCatalog::with_model_reader(
                                    crate::test_support::reader(),
                                ),
                            )),
                        )
                        .unwrap();
                    let dependencies =
                        RuntimeDependencies::from_registry(agents, AgentKey::new("pi"))
                            .unwrap()
                            .scope_agents(store, workspace, Some(root.join("sessions")));
                    let dependencies = if reserved {
                        dependencies.with_reservations(ExecutionReservations::default())
                    } else {
                        dependencies
                    };
                    let service = morino_service::try_allocate_service_id(backend).unwrap();
                    let mut adapter = dependencies.scoped_runtime(service.clone());
                    let mut request = AgentLaunchRequest::new(id, &root);
                    request.fresh_membership_epoch = Some(epoch);
                    assert!(matches!(
                        adapter.start(request),
                        Err(AgentStartError::InvalidResume { .. })
                    ));
                    assert_eq!(state.stops.load(Ordering::SeqCst), 1);
                    assert_eq!(state.pins.load(Ordering::SeqCst), 1);
                    let mut runtime = RuntimeService::with_catalog_runtime(
                        service,
                        adapter,
                        WorkerSpawner::new(|job| job()),
                        root,
                        dependencies.catalog(),
                    );
                    if bounded {
                        runtime
                            .enable_bounded_poll(NonZeroUsize::new(16).unwrap())
                            .unwrap();
                    }
                    runtime.begin_retirement();
                    for _ in 0..8 {
                        runtime.drain(Duration::from_millis(10));
                    }
                    assert!(
                        !runtime.retirement_ready().unwrap(),
                        "empty output cannot release a failed running child"
                    );
                    state.stopped.store(true, Ordering::SeqCst);
                    for _ in 0..8 {
                        runtime.drain(Duration::from_millis(10));
                    }
                    assert!(
                        !runtime.retirement_ready().unwrap(),
                        "physical stop alone cannot release retained custody"
                    );
                    state.drained.store(true, Ordering::SeqCst);
                    for _ in 0..12 {
                        runtime.drain(Duration::from_millis(10));
                    }
                    assert!(
                        runtime.retirement_ready().unwrap(),
                        "cleanup polling must continue after empty/drained output"
                    );
                    assert_eq!(state.pins.load(Ordering::SeqCst), 0);
                    assert_eq!(
                        state.stops.load(Ordering::SeqCst),
                        1,
                        "service polling must never retry a blocking stop"
                    );
                }
            }
        }
    }
    use morino_pi::{
        process::{RuntimeEvent, RuntimeEventKind},
        protocol::decode_record,
    };

    #[derive(Default)]
    struct Trace {
        generation: Option<u64>,
        starts: u64,
        issued: u64,
        pins: HashMap<(SessionId, u64), usize>,
        barriers: HashSet<(SessionId, u64)>,
        queries: Vec<(SessionId, u64)>,
        releases: Vec<(SessionId, u64)>,
        reservations: Vec<(SessionId, u64)>,
        effects: Vec<(SessionId, u64, String)>,
        frames: VecDeque<RuntimeEvent>,
    }

    struct Recording(Arc<Mutex<Trace>>);
    impl QueueCustody for Recording {
        fn reserve(&mut self, id: &SessionId, generation: u64) -> bool {
            let mut trace = self.0.lock().unwrap();
            trace.reservations.push((id.clone(), generation));
            if trace.generation != Some(generation) {
                return false;
            }
            *trace.pins.entry((id.clone(), generation)).or_default() += 1;
            true
        }
        fn drained(&mut self, id: &SessionId, generation: u64) -> bool {
            let mut trace = self.0.lock().unwrap();
            trace.queries.push((id.clone(), generation));
            trace.barriers.contains(&(id.clone(), generation))
        }
        fn release(&mut self, id: &SessionId, generation: u64) {
            let mut trace = self.0.lock().unwrap();
            trace.releases.push((id.clone(), generation));
            let key = (id.clone(), generation);
            if let Some(count) = trace.pins.get_mut(&key) {
                *count -= 1;
                if *count == 0 {
                    trace.pins.remove(&key);
                }
            }
        }
    }

    impl AgentRuntimeHost for Recording {
        fn queue_custody(&mut self) -> Option<&mut dyn QueueCustody> {
            Some(self)
        }
        fn status(&self, _: &SessionId) -> AgentStatus {
            self.0
                .lock()
                .unwrap()
                .generation
                .map_or(AgentStatus::NotRunning, |generation| AgentStatus::Running {
                    generation,
                })
        }
        fn start(
            &mut self,
            _request: AgentLaunchRequest,
        ) -> Result<AgentStartResult, agent_protocol::AgentStartError> {
            let native = crate::test_support::native_identity(&_request);
            let mut trace = self.0.lock().unwrap();
            trace.starts += 1;
            let generation = trace.starts;
            trace.generation = Some(generation);
            Ok(AgentStartResult::new(generation, native))
        }
        fn send(
            &mut self,
            id: &SessionId,
            command: SessionIntent,
        ) -> Result<Receipt, AgentCommandError> {
            let command = pi::agent::commands::encode_intent(command)?;

            let mut trace = self.0.lock().unwrap();
            let generation = trace.generation.expect("started recording source");
            assert!(
                trace
                    .pins
                    .get(&(id.clone(), generation))
                    .is_some_and(|count| *count > 0),
                "custody reached the source before destructive send"
            );
            trace.issued += 1;
            let issued = format!("recorded-{}", trace.issued);
            trace.effects.push((id.clone(), generation, issued.clone()));
            trace.frames.push_back(RuntimeEvent { observation: AgentObservation::synthetic(),
    session_id: id.clone(), generation, kind: RuntimeEventKind::Record(decode_record(serde_json::json!({"type":"response","id":issued,"command":command["type"],"success":true,"data":{"steering":[],"followUp":[]}}))) });
            Ok(Receipt::new(issued))
        }
        fn extension_response_typed(
            &mut self,
            _: &SessionId,
            _: ExtensionReply,
        ) -> Result<(), AgentCommandError> {
            unreachable!("not an extension control")
        }
        fn stop(&mut self, id: &SessionId, _: Duration) -> AgentStopOutcome {
            let generation = self
                .0
                .lock()
                .unwrap()
                .generation
                .take()
                .expect("started recording source");
            AgentStopOutcome::Stopped {
                session_id: id.clone(),
                generation,
                code: Some(0),
            }
        }
        fn poll(&mut self) -> Vec<AgentEnvelope> {
            let events: Vec<RuntimeEvent> = self.0.lock().unwrap().frames.drain(..).collect();
            events.into_iter().map(Into::into).collect()
        }
    }

    #[test]
    fn scoped_boxed_and_reserved_compositions_forward_original_custody_after_claim_loss() {
        for reserved in [false, true] {
            let trace = Arc::new(Mutex::new(Trace::default()));
            let source = Arc::clone(&trace);
            let mut policy = RuntimeDependencies::new(
                move || Box::new(Recording(Arc::clone(&source))),
                Arc::new(|_| Err("unused offline reader".into())),
            );
            if reserved {
                policy = policy.with_reservations(ExecutionReservations::default());
            }
            let service = morino_service::try_allocate_service_id(
                BackendId::parse("composed-custody").unwrap(),
            )
            .unwrap();
            let mut runtime = policy.scoped_runtime(service);
            let directory = tempfile::tempdir().unwrap();
            let id = SessionId::new("owned-source");
            let original = runtime
                .start(AgentLaunchRequest {
                    fresh_membership_epoch: None,
                    session: id.clone(),
                    workspace: directory.path().to_path_buf(),
                    storage_root: Some(directory.path().to_path_buf()),
                    resume: None,
                    selection: RecordedSelection::default(),
                    mcp_servers: Vec::new(),
                })
                .unwrap()
                .generation;
            assert!(
                !runtime
                    .queue_custody()
                    .expect("custody port")
                    .reserve(&id, original + 1)
            );
            assert_eq!(
                trace.lock().unwrap().reservations.len(),
                if reserved { 0 } else { 1 },
                "reserved source guard precedes inner admission"
            );
            assert!(trace.lock().unwrap().pins.is_empty());
            assert!(
                runtime
                    .queue_custody()
                    .expect("custody port")
                    .reserve(&id, original)
            );
            assert!(
                runtime
                    .queue_custody()
                    .expect("custody port")
                    .reserve(&id, original)
            );
            let request = runtime
                .send(
                    &id,
                    pi::agent::commands::intent_from_command(
                        serde_json::json!({"type":"clear_queue"}),
                    )
                    .unwrap(),
                )
                .map(|receipt| receipt.0)
                .unwrap();
            assert_eq!(
                trace.lock().unwrap().effects,
                vec![(id.clone(), original, request.clone())]
            );
            runtime.stop(&id, Duration::ZERO);
            if reserved {
                let before = trace.lock().unwrap().reservations.len();
                assert!(
                    !runtime
                        .queue_custody()
                        .expect("custody port")
                        .reserve(&id, original)
                );
                assert_eq!(trace.lock().unwrap().reservations.len(), before);
                assert!(
                    runtime
                        .send(
                            &id,
                            pi::agent::commands::intent_from_command(
                                serde_json::json!({"type":"clear_queue"})
                            )
                            .unwrap()
                        )
                        .map(|receipt| receipt.0)
                        .is_err()
                );
                assert_eq!(trace.lock().unwrap().effects.len(), 1);
            }
            // ReservedRuntime has released its execution claim; source custody is
            // still independently reachable and neither status nor claim loss is a barrier.
            assert!(
                !runtime
                    .queue_custody()
                    .expect("custody port")
                    .drained(&id, original)
            );
            runtime
                .queue_custody()
                .expect("custody port")
                .release(&id, original);
            assert_eq!(trace.lock().unwrap().pins[&(id.clone(), original)], 1);
            let replacement = runtime
                .start(AgentLaunchRequest {
                    fresh_membership_epoch: None,
                    session: id.clone(),
                    workspace: directory.path().to_path_buf(),
                    storage_root: Some(directory.path().to_path_buf()),
                    resume: None,
                    selection: RecordedSelection::default(),
                    mcp_servers: Vec::new(),
                })
                .unwrap()
                .generation;
            assert_ne!(replacement, original);
            let frames = runtime.poll();
            assert_eq!(frames.len(), 1);
            assert_eq!(frames[0].generation, original);
            assert!(
                matches!(&frames[0].kind, crate::runtime::AgentEvent::Response(response) if response.id.as_deref() == Some(request.as_str()) && response.command.as_deref() == Some("clear_queue"))
            );
            assert!(
                !runtime
                    .queue_custody()
                    .expect("custody port")
                    .drained(&id, original)
            );
            // An explicitly supplied boundary answer, not a native completion.
            trace
                .lock()
                .unwrap()
                .barriers
                .insert((id.clone(), original));
            assert!(
                runtime
                    .queue_custody()
                    .expect("custody port")
                    .drained(&id, original)
            );
            assert!(
                !runtime
                    .queue_custody()
                    .expect("custody port")
                    .drained(&id, replacement)
            );
            runtime
                .queue_custody()
                .expect("custody port")
                .release(&id, original);
            let trace = trace.lock().unwrap();
            assert!(trace.pins.is_empty());
            assert_eq!(
                trace.releases,
                vec![(id.clone(), original), (id.clone(), original)]
            );
            assert!(trace.queries.contains(&(id.clone(), original)));
        }
    }

    struct Unsupported;
    impl AgentRuntimeHost for Unsupported {
        fn status(&self, _: &SessionId) -> AgentStatus {
            unreachable!("no status evidence in this default-method control")
        }
        fn start(
            &mut self,
            _request: AgentLaunchRequest,
        ) -> Result<AgentStartResult, agent_protocol::AgentStartError> {
            unreachable!("no physical source")
        }
        fn send(&mut self, _: &SessionId, _: SessionIntent) -> Result<Receipt, AgentCommandError> {
            unreachable!("custody must refuse before a send")
        }
        fn extension_response_typed(
            &mut self,
            _: &SessionId,
            _: ExtensionReply,
        ) -> Result<(), AgentCommandError> {
            unreachable!()
        }
        fn stop(&mut self, _: &SessionId, _: Duration) -> AgentStopOutcome {
            unreachable!()
        }
        fn poll(&mut self) -> Vec<AgentEnvelope> {
            unreachable!()
        }
    }

    #[test]
    fn boxed_and_reserved_unsupported_adapter_cannot_claim_custody_or_a_drain_barrier() {
        for reserved in [false, true] {
            let mut policy = RuntimeDependencies::new(
                || Box::new(Unsupported),
                Arc::new(|_| Err("unused".into())),
            );
            if reserved {
                policy = policy.with_reservations(ExecutionReservations::default());
            }
            let service = morino_service::try_allocate_service_id(
                BackendId::parse("absent-custody").unwrap(),
            )
            .unwrap();
            let mut runtime = policy.scoped_runtime(service);
            let id = SessionId::new("unowned-source");
            assert!(runtime.queue_custody().is_none());
            assert!(
                !runtime
                    .queue_custody()
                    .is_some_and(|port| port.reserve(&id, 1))
            );
            assert!(
                !runtime
                    .queue_custody()
                    .is_some_and(|port| port.drained(&id, 1))
            );
            if let Some(port) = runtime.queue_custody() {
                port.release(&id, 1);
            }
        }
    }

    #[cfg(unix)]
    #[test]
    fn native_supervisor_compositions_forward_custody_reservation_drain_and_release() {
        use std::{os::unix::fs::PermissionsExt as _, time::Instant};

        for reserved in [false, true] {
            let directory = tempfile::tempdir().unwrap();
            let script = directory.path().join("custody-runtime");
            // A real local pipe/process owner, with no Pi SDK, model or network.
            std::fs::write(
                &script,
                format!("#!/usr/bin/env python3\nimport sys,json\nfor line in sys.stdin:\n command=json.loads(line)\n if command['type']=='get_state': print(json.dumps({{'type':'response','id':command['id'],'success':True,'data':{{'sessionId':'native-custody','sessionFile':{}}}}}),flush=True)\n", serde_json::json!(directory.path().join("native.jsonl"))),
            )
            .unwrap();
            std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
            let mut policy = RuntimeDependencies::new(
                move || Box::new(pi::process::RuntimeSupervisor::new(script.clone())),
                Arc::new(|_| Err("unused offline reader".into())),
            );
            if reserved {
                policy = policy.with_reservations(ExecutionReservations::default());
            }
            let service = morino_service::try_allocate_service_id(
                BackendId::parse("native-custody").unwrap(),
            )
            .unwrap();
            let mut runtime = policy.scoped_runtime(service);
            let id = SessionId::new("native-custody");
            let generation = runtime
                .start(AgentLaunchRequest {
                    fresh_membership_epoch: None,
                    session: id.clone(),
                    workspace: directory.path().to_path_buf(),
                    storage_root: Some(directory.path().to_path_buf()),
                    resume: None,
                    selection: RecordedSelection::default(),
                    mcp_servers: Vec::new(),
                })
                .unwrap()
                .generation;
            let wrong_generation = runtime
                .queue_custody()
                .expect("custody port")
                .reserve(&id, generation + 1);
            let first = runtime
                .queue_custody()
                .expect("custody port")
                .reserve(&id, generation);
            let second = runtime
                .queue_custody()
                .expect("custody port")
                .reserve(&id, generation);
            let live_drained = runtime
                .queue_custody()
                .expect("custody port")
                .drained(&id, generation);
            // Always settle the child before an assertion, including the red run.
            let outcome = runtime.stop(&id, Duration::from_secs(2));
            assert!(!wrong_generation);
            assert!(
                first && second,
                "reserved={reserved}: native adapter refused available custody"
            );
            assert!(!live_drained, "a running producer is not drain evidence");
            assert!(matches!(outcome, AgentStopOutcome::Stopped { .. }));

            let deadline = Instant::now() + Duration::from_secs(2);
            while !runtime
                .queue_custody()
                .expect("custody port")
                .drained(&id, generation)
                && Instant::now() < deadline
            {
                runtime.poll();
                std::thread::yield_now();
            }
            assert!(
                runtime
                    .queue_custody()
                    .expect("custody port")
                    .drained(&id, generation),
                "native drain barrier must cross the adapter"
            );
            assert!(
                !runtime
                    .queue_custody()
                    .expect("custody port")
                    .drained(&id, generation + 1)
            );
            runtime
                .queue_custody()
                .expect("custody port")
                .release(&id, generation);
            assert!(
                runtime
                    .queue_custody()
                    .expect("custody port")
                    .drained(&id, generation),
                "one original pin remains"
            );
            runtime
                .queue_custody()
                .expect("custody port")
                .release(&id, generation);
            assert!(
                !runtime
                    .queue_custody()
                    .expect("custody port")
                    .drained(&id, generation),
                "last release removes the native custody entry"
            );
        }
    }

    // Intentionally has no Pi codec, file layout or legacy hooks. This host accepts
    // its own opaque references and returns an adapter-owned receipt unchanged.
    #[derive(Default)]
    struct CanonicalTrace {
        launches: Vec<AgentLaunchRequest>,
        intents: Vec<(SessionId, SessionIntent)>,
        replies: Vec<(SessionId, ExtensionReply)>,
        children: Vec<(SessionId, SubagentAction)>,
        child_discoveries: Vec<SessionId>,
    }
    struct CanonicalHost(Arc<Mutex<CanonicalTrace>>);
    impl AgentRuntimeHost for CanonicalHost {
        fn subagents(&mut self) -> Option<&mut dyn SubagentObserver> {
            Some(self)
        }
        fn status(&self, session: &SessionId) -> AgentStatus {
            if self
                .0
                .lock()
                .unwrap()
                .launches
                .iter()
                .any(|r| &r.session == session)
            {
                AgentStatus::Running { generation: 91 }
            } else {
                AgentStatus::NotRunning
            }
        }
        fn start(
            &mut self,
            request: AgentLaunchRequest,
        ) -> Result<AgentStartResult, agent_protocol::AgentStartError> {
            let native = crate::test_support::native_identity(&request);
            self.0.lock().unwrap().launches.push(request);
            Ok(AgentStartResult::new(91, native))
        }
        fn send(
            &mut self,
            session: &SessionId,
            intent: SessionIntent,
        ) -> Result<Receipt, AgentCommandError> {
            self.0
                .lock()
                .unwrap()
                .intents
                .push((session.clone(), intent));
            Ok(Receipt::new("memory:receipt/雪/opaque"))
        }
        fn extension_response_typed(
            &mut self,
            session: &SessionId,
            reply: ExtensionReply,
        ) -> Result<(), AgentCommandError> {
            self.0
                .lock()
                .unwrap()
                .replies
                .push((session.clone(), reply));
            Ok(())
        }
        fn stop(&mut self, session: &SessionId, _: Duration) -> AgentStopOutcome {
            AgentStopOutcome::NotRunning {
                session_id: session.clone(),
            }
        }
        fn poll(&mut self) -> Vec<AgentEnvelope> {
            vec![]
        }
    }

    #[test]
    fn canonical_overrides_survive_boxed_and_reserved_forwarding_without_pi_hooks() {
        for reserved in [false, true] {
            let trace = Arc::new(Mutex::new(CanonicalTrace::default()));
            let captured = trace.clone();
            let mut policy = RuntimeDependencies::new(
                move || Box::new(CanonicalHost(captured.clone())),
                Arc::new(|_| Err("unused".into())),
            );
            if reserved {
                policy = policy.with_reservations(ExecutionReservations::default());
            }
            let service = morino_service::try_allocate_service_id(
                BackendId::parse("canonical-forwarding").unwrap(),
            )
            .unwrap();
            let mut host = policy.scoped_runtime(service);
            let directory = tempfile::tempdir().unwrap();
            let mut request =
                AgentLaunchRequest::new(SessionId::new("memory-session"), directory.path());
            request.resume = Some(NativeSessionRef::opaque("memory", "not/a/file:雪"));
            request.selection = RecordedSelection {
                model: Some(ModelIdentity::new("provider", "effective")),
                preceding_model_change: Some(ModelIdentity::new("router", "virtual")),
                thinking: Some(ThinkingLevel::Unknown("future".into())),
                has_messages: true,
                options: Vec::new(),
            };
            if reserved {
                // This fixture captures Pi's catalog policy, which refuses foreign
                // locators before the independent canonical host receives a launch.
                let error = host.start(request.clone()).unwrap_err();
                assert!(
                    matches!(error, agent_protocol::AgentStartError::InvalidResume { detail } if detail.contains("unsupported"))
                );
                assert!(trace.lock().unwrap().launches.is_empty());
                request.resume = None;
                // Keep the raw captured root, including its spelling, for the host.
                request.storage_root = Some(directory.path().join("raw/../storage"));
            }
            assert_eq!(host.start(request.clone()).unwrap().generation, 91);
            assert_eq!(trace.lock().unwrap().launches, [request.clone()]);
            let intent = SessionIntent::Compact {
                instructions: Some("preserve exact intent".into()),
            };
            assert_eq!(
                host.send(&request.session, intent.clone()).unwrap(),
                Receipt::new("memory:receipt/雪/opaque")
            );
            let reply = ExtensionReply {
                id: "dialog:opaque".into(),
                answer: ExtensionAnswer::Cancelled,
            };
            host.extension_response_typed(&request.session, reply.clone())
                .unwrap();
            let trace = trace.lock().unwrap();
            assert_eq!(trace.intents, [(request.session.clone(), intent)]);
            assert_eq!(trace.replies, [(request.session, reply)]);
        }
    }

    impl SubagentObserver for CanonicalHost {
        fn validate(&mut self, _: &SessionId, _: &SubagentAction) -> Result<(), AgentCommandError> {
            Ok(())
        }
        fn discover(&mut self, session: &SessionId) -> Result<Receipt, AgentCommandError> {
            self.0
                .lock()
                .unwrap()
                .child_discoveries
                .push(session.clone());
            Ok(Receipt::new("child:discovery"))
        }
        fn refresh(&mut self, session: &SessionId) -> Result<Receipt, AgentCommandError> {
            self.child_action(session, SubagentAction::Refresh)
        }
        fn inspect(
            &mut self,
            session: &SessionId,
            request: SubagentInspectionRequest,
        ) -> Result<Receipt, AgentCommandError> {
            self.child_action(session, SubagentAction::Inspect(request))
        }
        fn steer(
            &mut self,
            session: &SessionId,
            request: ObservationSteerRequest,
        ) -> Result<Receipt, AgentCommandError> {
            self.child_action(session, SubagentAction::Steer(request))
        }
    }
    impl CanonicalHost {
        fn child_action(
            &mut self,
            session: &SessionId,
            action: SubagentAction,
        ) -> Result<Receipt, AgentCommandError> {
            self.0
                .lock()
                .unwrap()
                .children
                .push((session.clone(), action));
            Ok(Receipt::new("child:exact-receipt"))
        }
    }

    #[test]
    fn optional_child_port_composition_preserves_absence_claims_and_exact_requests() {
        for reserved in [false, true] {
            let absent = RuntimeDependencies::new(
                || Box::new(Unsupported),
                Arc::new(|_| Err("unused".into())),
            );
            let absent = if reserved {
                absent.with_reservations(ExecutionReservations::default())
            } else {
                absent
            };
            let service = morino_service::try_allocate_service_id(
                BackendId::parse("absent-subagents").unwrap(),
            )
            .unwrap();
            assert!(absent.scoped_runtime(service).subagents().is_none());
            let trace = Arc::new(Mutex::new(CanonicalTrace::default()));
            let captured = trace.clone();
            let policy = RuntimeDependencies::new(
                move || Box::new(CanonicalHost(captured.clone())),
                Arc::new(|_| Err("unused".into())),
            );
            let policy = if reserved {
                policy.with_reservations(ExecutionReservations::default())
            } else {
                policy
            };
            let service = morino_service::try_allocate_service_id(
                BackendId::parse("child-forwarding").unwrap(),
            )
            .unwrap();
            let mut host = policy.scoped_runtime(service);
            let directory = tempfile::tempdir().unwrap();
            let id = SessionId::new("child-owner");
            if reserved {
                assert!(matches!(
                    host.subagents().unwrap().refresh(&id),
                    Err(AgentCommandError::NotRunning { .. })
                ));
                assert!(trace.lock().unwrap().children.is_empty());
            }
            let mut launch = AgentLaunchRequest::new(id.clone(), directory.path());
            launch.storage_root = Some(directory.path().join("sessions"));
            host.start(launch).unwrap();
            let target = ObservationTarget {
                identity: ObservationIdentity {
                    owner_session_uuid: id.0.clone(),
                    provider_id: "another-agent".into(),
                    run_id: "opaque run / 雪".into(),
                    node_id: "nested:0".into(),
                },
                epoch: "exact-epoch".into(),
            };
            let observed = SubagentInspectionRequest::Observation(ObservationInspectRequest {
                request_id: "observed-original".into(),
                target: target.clone(),
                limit: 19,
            });
            let probe = ObservationSteerRequest {
                request_id: "uncertain-original".into(),
                target,
                message: String::new(),
                receipt_only: true,
            };
            let port = host.subagents().unwrap();
            assert_eq!(port.discover(&id).unwrap(), Receipt::new("child:discovery"));
            assert_eq!(
                port.inspect(&id, observed.clone()).unwrap(),
                Receipt::new("child:exact-receipt")
            );
            assert_eq!(
                port.steer(&id, probe.clone()).unwrap(),
                Receipt::new("child:exact-receipt")
            );
            assert_eq!(
                port.refresh(&id).unwrap(),
                Receipt::new("child:exact-receipt")
            );
            let trace = trace.lock().unwrap();
            assert_eq!(
                trace.child_discoveries.as_slice(),
                std::slice::from_ref(&id)
            );
            assert_eq!(
                trace.children,
                [
                    SubagentAction::Inspect(observed),
                    SubagentAction::Steer(probe),
                    SubagentAction::Refresh
                ]
                .map(|action| (id.clone(), action))
            );
            assert!(
                trace.intents.is_empty(),
                "active children never become parent intents"
            );
        }
    }

    #[test]
    fn session_mcp_provider_injects_servers_across_start_prepare_and_install() {
        #[derive(Default)]
        struct RecordedMcp {
            starts: Vec<Vec<BuiltinMcpServer>>,
            prepares: Vec<Vec<BuiltinMcpServer>>,
            installs: Vec<Vec<BuiltinMcpServer>>,
        }
        struct McpHost(Arc<Mutex<RecordedMcp>>);
        impl AgentRuntimeHost for McpHost {
            fn status(&self, _: &SessionId) -> AgentStatus {
                AgentStatus::NotRunning
            }
            fn start(
                &mut self,
                request: AgentLaunchRequest,
            ) -> Result<AgentStartResult, AgentStartError> {
                self.0
                    .lock()
                    .unwrap()
                    .starts
                    .push(request.mcp_servers.clone());
                Ok(AgentStartResult::new(
                    1,
                    crate::test_support::native_identity(&request),
                ))
            }
            fn prepare_start(
                &self,
                request: &AgentLaunchRequest,
                _: StartPreparation,
            ) -> Option<Result<Box<dyn Any + Send>, AgentStartError>> {
                self.0
                    .lock()
                    .unwrap()
                    .prepares
                    .push(request.mcp_servers.clone());
                Some(Ok(Box::new(())))
            }
            fn install_start(
                &mut self,
                request: AgentLaunchRequest,
                _: PreparedStart,
            ) -> Result<AgentStartResult, AgentStartError> {
                self.0
                    .lock()
                    .unwrap()
                    .installs
                    .push(request.mcp_servers.clone());
                Ok(AgentStartResult::new(
                    2,
                    crate::test_support::native_identity(&request),
                ))
            }
            fn send(
                &mut self,
                _: &SessionId,
                _: SessionIntent,
            ) -> Result<Receipt, AgentCommandError> {
                unreachable!()
            }
            fn extension_response_typed(
                &mut self,
                _: &SessionId,
                _: ExtensionReply,
            ) -> Result<(), AgentCommandError> {
                unreachable!()
            }
            fn stop(&mut self, session: &SessionId, _: Duration) -> AgentStopOutcome {
                AgentStopOutcome::NotRunning {
                    session_id: session.clone(),
                }
            }
            fn poll(&mut self) -> Vec<AgentEnvelope> {
                Vec::new()
            }
        }

        let directory = tempfile::tempdir().unwrap();
        let workspace = WorkspaceKey {
            backend: BackendId::parse("mcp-test").unwrap(),
            workspace: morino_domain::workspace::WorkspaceId::parse("ws-1").unwrap(),
        };
        let session = SessionId::new("sess-1");
        let expected_server = BuiltinMcpServer {
            name: "morino".into(),
            url: "http://127.0.0.1:43210/mcp".into(),
            bearer_token: "tok-123".into(),
        };
        let service = morino_service::try_allocate_service_id(workspace.backend.clone()).unwrap();

        // Without a provider, mcp_servers stays empty.
        let unconfigured_trace = Arc::new(Mutex::new(RecordedMcp::default()));
        let unconfigured_captured = Arc::clone(&unconfigured_trace);
        let unconfigured = RuntimeDependencies::new(
            move || Box::new(McpHost(Arc::clone(&unconfigured_captured))),
            Arc::new(|_| Err("unused".into())),
        );
        let mut unconfigured_host = unconfigured.scoped_runtime(service.clone());
        let base_request = AgentLaunchRequest::new(session.clone(), directory.path());
        unconfigured_host.start(base_request.clone()).unwrap();
        let prepared = unconfigured_host
            .prepare_start(&base_request, StartPreparation::default())
            .unwrap()
            .unwrap();
        unconfigured_host
            .install_start(
                base_request.clone(),
                PreparedStart::new(AgentKey::new("mcp"), session.clone(), prepared),
            )
            .unwrap();
        {
            let recorded = unconfigured_trace.lock().unwrap();
            assert_eq!(recorded.starts, vec![Vec::<BuiltinMcpServer>::new()]);
            assert_eq!(recorded.prepares, vec![Vec::<BuiltinMcpServer>::new()]);
            assert_eq!(recorded.installs, vec![Vec::<BuiltinMcpServer>::new()]);
        }

        // With a provider after scope_agents, start/prepare_start/install_start receive it.
        let trace = Arc::new(Mutex::new(RecordedMcp::default()));
        let captured = Arc::clone(&trace);
        let expected_ws = workspace.clone();
        let expected_sess = session.clone();
        let server_clone = expected_server.clone();
        let mut deps = RuntimeDependencies::new(
            move || Box::new(McpHost(Arc::clone(&captured))),
            Arc::new(|_| Err("unused".into())),
        )
        .with_session_mcp_provider(Arc::new(move |ws, sess| {
            assert_eq!(ws, &expected_ws);
            assert_eq!(sess, &expected_sess);
            vec![server_clone.clone()]
        }));
        deps.scoped_workspace = Some(workspace);
        let mut host = deps.scoped_runtime(service);
        host.start(base_request.clone()).unwrap();
        let prepared = host
            .prepare_start(&base_request, StartPreparation::default())
            .unwrap()
            .unwrap();
        host.install_start(
            base_request,
            PreparedStart::new(AgentKey::new("mcp"), session, prepared),
        )
        .unwrap();
        let recorded = trace.lock().unwrap();
        assert_eq!(recorded.starts, vec![vec![expected_server.clone()]]);
        assert_eq!(recorded.prepares, vec![vec![expected_server.clone()]]);
        assert_eq!(recorded.installs, vec![vec![expected_server]]);
    }
}
