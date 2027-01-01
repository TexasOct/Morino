use std::{
    collections::{HashMap, VecDeque},
    num::NonZeroUsize,
    sync::{Arc, Mutex, atomic::AtomicU64},
};

use morino_agent_protocol::AgentRuntimeHost;
use morino_api::{
    BackendSnapshot,
    events::EventHub,
    identity::EventCursor,
    requests::{RequestQueue, RequestSequence},
};
use morino_domain::session::catalog::SessionCatalog;
use morino_sessions::service::RuntimeService;

use super::{
    LocalBackend, LocalBackendConfig, LocalBackendWorker,
    handle::{self, Inner, ServiceIdentity},
    lifecycle, provisioning, queue, session,
    state::{
        BackendState, HistoryState, InteractionState, LifecycleState, OutcomesState, QueueState,
        ServicesState, SessionsState, TerminalState,
    },
    summaries, terminal,
};
use crate::{
    REQUEST_CAPACITY,
    backend::history::{coalescer::LiveStreamCoalescer, durable_writer::DurableHistoryWriter},
    files::FileServiceAdapter,
    workspaces::WorkspaceRegistryAdapter,
};

impl LocalBackend {
    /// Compose a backend over the delivered headless services.
    ///
    /// `runtime`, `files` and `registry` must already be scoped to
    /// `config.workspace`; the worker adopts them unchanged and never
    /// manufactures state in their place.
    pub fn new<A: AgentRuntimeHost + 'static>(
        config: LocalBackendConfig,
        runtime: RuntimeService<A>,
        files: FileServiceAdapter,
        registry: WorkspaceRegistryAdapter,
    ) -> (Self, LocalBackendWorker<A>) {
        // The service identity of one lifetime is shared with the runtime
        // service, so a runtime lease issued by the execution owner validates
        // against this backend without a second epoch. Request/query/hub scopes
        // all use that same identity.
        let service = runtime.service_id().clone();
        debug_assert_eq!(service.backend, config.backend_id);
        let sequence = RequestSequence::new(service.clone());
        let (requests, command_rx) = RequestQueue::bounded_with_sequence(
            sequence.clone(),
            NonZeroUsize::new(REQUEST_CAPACITY).unwrap(),
        );
        let (query_queue, query_rx) = RequestQueue::bounded_with_sequence(
            sequence.clone(),
            NonZeroUsize::new(REQUEST_CAPACITY).unwrap(),
        );
        let initial_snapshot = BackendSnapshot {
            terminal_agents: Vec::new(),
            queue_recoveries: Vec::new(),
            cursor: EventCursor {
                service: service.clone(),
                revision: 0,
            },
            registry: registry.snapshot(),
            sessions: Vec::new(),
        };
        let hub = EventHub::new(
            service.clone(),
            handle::Published {
                snapshot: initial_snapshot,
                detail_sources: HashMap::new(),
            },
        );
        let (terminal_ingress, terminal_rx) = terminal::channel();
        let (reserved_ingress, reserved_rx) = provisioning::channel();
        let (naming_tx, naming_rx) = session::naming_channel();
        let inner = Arc::new(Inner {
            permission_consumer: runtime.permission_consumer(),
            terminal_ingress,
            reserved_ingress,
            terminal_sequence: AtomicU64::new(1),
            agents: runtime.agent_directory(),
            workspace: config.workspace.clone(),
            profile: runtime.agent_profile(),
            identity: ServiceIdentity {
                service: service.clone(),
                capabilities: config.capabilities,
            },
            summaries: summaries::ResidentHub::new(service.clone()),
            requests,
            query_queue,
            hub,
            command_started: Arc::new(Mutex::new(HashMap::new())),
            command_completions: Mutex::new(HashMap::new()),
            query_completions: Mutex::default(),
            admission: Mutex::new(lifecycle::Admission::new(sequence.clone())),
        });
        let durable_history = registry.durable_history();
        let durable_writer = DurableHistoryWriter::new(durable_history.clone());
        let state = BackendState {
            services: ServicesState {
                workspace: config.workspace,
                runtime,
                files,
                registry,
                published_registry_revision: None,
                catalog: SessionCatalog::default(),
                offline_reader: config.offline_reader,
                naming_service: None,
                session_title_observer: None,
                notification_sink: None,
                reading: Default::default(),
            },
            sessions: SessionsState {
                sessions: HashMap::new(),
                opening: lifecycle::OpeningState::new(),
                prompts: HashMap::new(),
                session_naming: HashMap::new(),
                next_naming_job: 1,
                reserved_prompts: Vec::new(),
                reserved_starts: Vec::new(),
                runtime_intents: HashMap::new(),
                child_history: Default::default(),
            },
            lifecycle: LifecycleState {
                next_preparation: 0,
                session_closes: HashMap::new(),
                workspace_releases: HashMap::new(),
                preparations: Default::default(),
                releases: lifecycle::ReleaseState::default(),
            },
            queue: QueueState {
                queue_controls: HashMap::new(),
                queue_admissions: VecDeque::new(),
                queue_reconciliation: queue::ReconciliationLedger::default(),
                queue_recovery_publication_error: None,
                queue_terminal_order: VecDeque::new(),
            },
            history: HistoryState {
                pages: Default::default(),
                durable_history,
                durable_writer,
                durable_fingerprints: HashMap::new(),
                live_coalescer: LiveStreamCoalescer::new(),
                history_refresh: Default::default(),
                history_recovery: Default::default(),
                deferred_history_reads: HashMap::new(),
                accepted_history_reads: HashMap::new(),
                history_probe_offset: 0,
                preview_pressure: None,
                preview_receipt_scopes: HashMap::new(),
            },
            interaction: InteractionState {
                extensions: session::ExtensionState::default(),
                editor_text: session::EditorTextState::default(),
                command_discoveries: Vec::new(),
                native_commands: HashMap::new(),
                renames: HashMap::new(),
                permission_decisions: HashMap::new(),
                inspections: HashMap::new(),
                notifications: HashMap::new(),
            },
            outcomes: OutcomesState {
                outcomes: HashMap::new(),
                order: VecDeque::new(),
            },
            terminal: TerminalState {
                terminal_agents: HashMap::new(),
            },
        };
        let worker = LocalBackendWorker {
            terminal_rx,
            reserved_rx,
            naming_tx,
            naming_rx,
            worker_wake: None,
            inner: Arc::clone(&inner),
            sequence: sequence.clone(),
            state,
            command_rx,
            query_rx,
        };
        (Self { inner }, worker)
    }
}
