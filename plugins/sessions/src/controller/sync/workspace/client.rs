//! The workspace subscription and permission-consumer acquisition.
//!
//! One bootstrap/subscribe pair per controller; resync replaces observations
//! without touching original requests. This is not a second Backend API: the
//! feature modules submit their own commands and retain their own handles.
use std::{collections::HashSet, sync::Arc};

use morino_api::{
    BackendError, BackendHandle, BackendSnapshot, ErrorCode, PermissionConsumerRequest, ServiceId,
    Subscription, SubscriptionPoll, Wake, WorkspaceKey,
    events::{BackendEvent, Event},
    identity::{EventCursor, ResourceKey},
};
use morino_domain::session::permission::PermissionConsumerGuard;

pub(crate) enum ClientObservation {
    Empty,
    Ignored,
    Snapshot(BackendSnapshot),
    Event(Event<BackendEvent>),
    Closed,
}

/// Whether this workspace client is permitted to acquire permission-response authority.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ResponseMode {
    Interactive,
    ReadOnly,
}

pub(crate) struct WorkspaceClient {
    pub(crate) backend: BackendHandle,
    pub(crate) permission_consumer: Option<PermissionConsumerGuard>,
    pub(crate) permission_request: Option<PermissionConsumerRequest>,
    response_mode: ResponseMode,
    response_generation: u64,
    permission_request_generation: Option<u64>,
    pub(crate) workspace: WorkspaceKey,
    pub(crate) service: ServiceId,
    cursor: Option<EventCursor>,
    pub(crate) subscription: Option<Subscription<BackendEvent>>,
    pub(crate) resync: bool,
    pub(crate) closed: bool,
    // Terminal observation failures withdraw custody without hiding the refusal
    // or retrying bootstrap until an explicit refresh.
    pub(crate) observation_error: Option<BackendError>,
    wake: Option<Wake>,
    // Stored callbacks retain only a weak interest, even after subscription drop.
    _interest: Arc<()>,
    buffered: Option<ClientObservation>,
}

impl WorkspaceClient {
    #[cfg(test)]
    pub(crate) fn new(
        backend: BackendHandle,
        workspace: WorkspaceKey,
        wake: Option<Wake>,
    ) -> Result<Self, BackendError> {
        Self::new_with_mode(backend, workspace, wake, ResponseMode::Interactive)
    }

    pub(crate) fn new_with_mode(
        backend: BackendHandle,
        workspace: WorkspaceKey,
        wake: Option<Wake>,
        response_mode: ResponseMode,
    ) -> Result<Self, BackendError> {
        let service = backend.identity();
        service.validate_workspace(&workspace)?;
        if service.epoch == 0 {
            return Err(BackendError::new(
                ErrorCode::StaleService,
                "zero service epoch",
            ));
        }
        // Do not claim to respond until an atomic bootstrap has been validated.
        let permission_consumer = None;
        let interest = Arc::new(());
        let weak = Arc::downgrade(&interest);
        let wake = wake.map(|wake| {
            Arc::new(move || {
                if let Some(_interest) = weak.upgrade() {
                    wake();
                }
            }) as Wake
        });
        Ok(Self {
            backend,
            permission_consumer,
            permission_request: None,
            response_mode,
            response_generation: 0,
            permission_request_generation: None,
            workspace,
            service,
            cursor: None,
            subscription: None,
            resync: true,
            closed: false,
            observation_error: None,
            wake,
            _interest: interest,
            buffered: None,
        })
    }

    pub(crate) fn service(&self) -> &ServiceId {
        &self.service
    }

    /// Switches permission-response authority without tearing down observation.
    pub(crate) fn set_response_mode(&mut self, mode: ResponseMode) {
        if self.response_mode == mode {
            return;
        }
        self.response_mode = mode;
        self.response_generation = self.response_generation.wrapping_add(1);
        match mode {
            ResponseMode::ReadOnly => {
                self.permission_consumer = None;
                self.permission_request = None;
                self.permission_request_generation = None;
            }
            ResponseMode::Interactive => {
                if !self.closed
                    && self.subscription.is_some()
                    && self.permission_consumer.is_none()
                    && self.permission_request.is_none()
                {
                    if let Ok(request) = self
                        .backend
                        .request_permission_consumer(&self.workspace, self.wake.clone())
                    {
                        self.permission_request = Some(request);
                        self.permission_request_generation = Some(self.response_generation);
                        let _ = self.poll_permission_consumer();
                    }
                }
            }
        }
    }

    pub(crate) fn workspace(&self) -> &WorkspaceKey {
        &self.workspace
    }

    /// A fresh presentation opening must not consume lookahead from its
    /// predecessor. Replace observations without touching original requests.
    pub(crate) fn refresh_observations(&mut self) {
        self.buffered = None;
        self.subscription = None;
        self.resync = true;
        self.closed = false;
        self.observation_error = None;
    }

    pub(crate) fn bootstrap(&mut self) -> Result<BackendSnapshot, BackendError> {
        if let Some(error) = &self.observation_error {
            return Err(error.clone());
        }
        let result = self.bootstrap_inner();
        if let Err(error) = &result
            && error.code != ErrorCode::Busy
        {
            self.permission_request = None;
            self.permission_request_generation = None;
            self.permission_consumer = None;
            self.closed = true;
            self.observation_error = Some(error.clone());
        }
        result
    }

    fn bootstrap_inner(&mut self) -> Result<BackendSnapshot, BackendError> {
        self.service.validate_service(&self.backend.identity())?;
        let bootstrap = self.backend.snapshot_subscribe(
            vec![ResourceKey::Workspace(self.workspace.clone())],
            self.wake.clone(),
        )?;
        let mut snapshot = bootstrap.snapshot;
        self.service.validate_service(&snapshot.cursor.service)?;
        if self
            .cursor
            .as_ref()
            .is_some_and(|cursor| snapshot.cursor.revision < cursor.revision)
        {
            return Err(BackendError::new(
                ErrorCode::StaleRevision,
                "bootstrap cursor regressed",
            ));
        }
        if !snapshot
            .registry
            .workspaces
            .iter()
            .any(|entry| entry.id == self.workspace.workspace)
        {
            return Err(BackendError::new(
                ErrorCode::NotFound,
                "bound workspace is absent from registry",
            ));
        }
        snapshot
            .sessions
            .retain(|session| session.key.workspace == self.workspace);
        let mut seen = HashSet::new();
        for session in &snapshot.sessions {
            if !seen.insert(&session.key)
                || session.key.session != session.summary.id
                || session.generation == Some(0)
            {
                return Err(BackendError::new(
                    ErrorCode::InvalidInput,
                    "snapshot session identity disagrees",
                ));
            }
        }
        // Start only after validation, but do not suspend observation while IO
        // is pending: closure/workspace release must still cancel that interest.
        // Temporary resync retains both pending interest and a granted epoch.
        if self.response_mode == ResponseMode::Interactive
            && self.permission_consumer.is_none()
            && self.permission_request.is_none()
        {
            self.permission_request = match self
                .backend
                .request_permission_consumer(&self.workspace, self.wake.clone())
            {
                Ok(request) => {
                    self.permission_request_generation = Some(self.response_generation);
                    Some(request)
                }
                Err(error) if error.code == ErrorCode::Unsupported => None,
                Err(error) => return Err(error),
            };
        }
        self.poll_permission_consumer()?;
        // Adopt the atomic pair only after validation; original requests survive.
        self.cursor = Some(snapshot.cursor.clone());
        self.subscription = Some(bootstrap.subscription);
        self.resync = false;
        self.closed = false;
        Ok(snapshot)
    }

    fn poll_permission_consumer(&mut self) -> Result<(), BackendError> {
        if self.response_mode != ResponseMode::Interactive
            || self.permission_request_generation != Some(self.response_generation)
        {
            self.permission_request = None;
            self.permission_request_generation = None;
            return Ok(());
        }
        if let Some(request) = &mut self.permission_request {
            match request.try_take() {
                Ok(Some(guard)) => {
                    if self.response_mode == ResponseMode::Interactive
                        && self.permission_request_generation == Some(self.response_generation)
                    {
                        self.permission_consumer = Some(guard);
                    }
                    self.permission_request = None;
                    self.permission_request_generation = None;
                }
                Ok(None) => {}
                Err(error) if error.code == ErrorCode::Busy => {}
                Err(error) => {
                    self.permission_request = None;
                    self.permission_request_generation = None;
                    return Err(error);
                }
            }
        }
        Ok(())
    }

    pub(crate) fn poll_observation(&mut self) -> Result<ClientObservation, BackendError> {
        if let Some(error) = &self.observation_error {
            return Err(error.clone());
        }
        let result = self.poll_observation_inner().and_then(|observation| {
            if !self.closed
                && self.subscription.is_some()
                && self.response_mode == ResponseMode::Interactive
            {
                self.poll_permission_consumer()?;
            }
            Ok(observation)
        });
        if let Err(error) = &result
            && error.code != ErrorCode::Busy
        {
            self.permission_request = None;
            self.permission_request_generation = None;
            self.permission_consumer = None;
            self.closed = true;
            self.observation_error = Some(error.clone());
        }
        result
    }

    fn poll_observation_inner(&mut self) -> Result<ClientObservation, BackendError> {
        self.service.validate_service(&self.backend.identity())?;
        if let Some(observation) = self.buffered.take() {
            return Ok(observation);
        }
        if self.closed {
            return Ok(ClientObservation::Empty);
        }
        if self.resync {
            return self.bootstrap().map(ClientObservation::Snapshot);
        }
        match self
            .subscription
            .as_ref()
            .expect("bootstrapped subscription")
            .try_poll()?
        {
            SubscriptionPoll::Empty => Ok(ClientObservation::Empty),
            SubscriptionPoll::Closed => {
                self.closed = true;
                self.permission_request = None;
                self.permission_request_generation = None;
                self.permission_consumer = None;
                Ok(ClientObservation::Closed)
            }
            SubscriptionPoll::ResyncRequired { cursor } => {
                self.resync = true;
                self.service.validate_service(&cursor.service)?;
                self.bootstrap().map(ClientObservation::Snapshot)
            }
            SubscriptionPoll::Event(event) => self.accept_event(event),
        }
    }

    /// Withdraw observation and permission interest. Original requests owned
    /// by feature modules are untouched.
    pub(crate) fn withdraw(&mut self) {
        self.subscription = None;
        self.buffered = None;
        self.permission_request = None;
        self.permission_request_generation = None;
        self.permission_consumer = None;
        self.closed = true;
        self.resync = false;
    }

    pub(crate) fn retain_observation(&mut self, observation: ClientObservation) {
        self.buffered = Some(observation);
    }

    pub(crate) fn accept_event(
        &mut self,
        event: Event<BackendEvent>,
    ) -> Result<ClientObservation, BackendError> {
        self.service.validate_service(&event.cursor.service)?;
        if self
            .cursor
            .as_ref()
            .is_some_and(|cursor| event.cursor.revision <= cursor.revision)
        {
            return Err(BackendError::new(
                ErrorCode::StaleRevision,
                "event cursor duplicated or regressed",
            ));
        }
        // The hub currently delivers globally. Ignored resources still consume
        // their valid global cursor, so the next matching event remains ordered.
        self.cursor = Some(event.cursor.clone());
        if matches!(&event.value, BackendEvent::WorkspaceReleased(workspace) if workspace == &self.workspace)
        {
            self.permission_request = None;
            self.permission_request_generation = None;
            self.permission_consumer = None;
            self.closed = true;
            self.subscription = None;
        }
        let matching = match &event.value {
            BackendEvent::TerminalAgentsChanged(_) => false,
            BackendEvent::QueueRecoveriesChanged => true,
            BackendEvent::RegistryChanged(_) => true,
            BackendEvent::SessionChanged(session) => {
                if session.key.session != session.summary.id || session.generation == Some(0) {
                    return Err(BackendError::new(
                        ErrorCode::InvalidInput,
                        "invalid observed session identity",
                    ));
                }
                session.key.workspace == self.workspace
            }
            BackendEvent::SessionReleased(lease) => {
                self.service.validate_service(&lease.service)?;
                lease.session.workspace == self.workspace
            }
            BackendEvent::SessionRemoved(session) => session.workspace == self.workspace,
            BackendEvent::WorkspaceReleased(workspace) => workspace == &self.workspace,
            BackendEvent::Diagnostic { resource, .. } => match resource {
                ResourceKey::Backend(backend) => backend == &self.service.backend,
                ResourceKey::Workspace(workspace) => workspace == &self.workspace,
                ResourceKey::Session(session) => session.workspace == self.workspace,
                ResourceKey::File(file) => file.workspace == self.workspace,
            },
        };
        Ok(if matching {
            ClientObservation::Event(event)
        } else {
            ClientObservation::Ignored
        })
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use std::{
        collections::{HashMap, HashSet},
        num::NonZeroUsize,
        path::Path,
        sync::{
            Arc, Mutex,
            atomic::{AtomicBool, AtomicUsize, Ordering},
        },
    };

    use morino_api::{
        Backend, BackendError, BackendHandle, BackendId, BackendSnapshot, Cancellation,
        Capabilities, Command, CommandResult, ErrorCode, LocalLifetimePolicy,
        PermissionConsumerRequest, Query, QueryResult, QueueRecoveryConsumer, QueueRecoveryOwner,
        RequestHandle, RequestId, RequestPoll, ServiceId, SessionKey, SnapshotSubscription, Wake,
        WorkspaceKey,
        events::{BackendEvent, EventHub},
        identity::{EventCursor, ResourceKey},
        requests::{
            AdmittedRequest, Completion, RequestPhase, RequestQueue, RequestReceiver,
            RequestSequence, RetainedOutcome,
        },
        snapshots::{
            InputCapabilities, OpeningSnapshot, RegistrySnapshot, SessionSnapshot, SettingsSnapshot,
        },
    };
    use morino_domain::{
        ConversationState, RuntimeState, SessionId, SessionSummary,
        session::{
            permission::{PermissionConsumer, PermissionConsumerGuard},
            provenance::TranscriptSnapshot,
            subagents::{
                SubagentInspectionRequest, SubagentInspectionTarget,
                observation::{ObservationSteerRequest, ObservationTarget},
            },
        },
        workspace::{ProjectId, WorkspaceDefinition, WorkspaceId, WorkspaceNaming},
    };
    use morino_logging::{LogScope, OperationOrigin};

    use super::{super::WorkspaceState, ClientObservation, WorkspaceClient};

    #[test]
    fn dormant_session_removal_updates_membership_without_a_diagnostic_or_stream_reset() {
        let backend = CommandBackend::new(4);
        let key = backend.session("dormant");
        let mut dormant = crate::controller::input::drafts::composer::test_snapshot(&key);
        dormant.generation = None;
        backend.publish_session_generation(dormant.summary, false, None, None);
        let mut client = backend.client();
        let initial = client.bootstrap().unwrap();
        let mut state = WorkspaceState::default();
        state
            .replace(initial, &backend.workspace, &backend.service)
            .unwrap();
        let complete_at = state.complete_at.clone();
        assert_eq!(state.snapshot.as_ref().unwrap().sessions.len(), 1);
        backend.publish_event(BackendEvent::SessionRemoved(key.clone()));
        let ClientObservation::Event(event) = client.poll_observation().unwrap() else {
            panic!("normal removal must preserve the event stream");
        };
        state
            .event(&event, &backend.workspace, &backend.service)
            .unwrap();
        assert!(state.snapshot.as_ref().unwrap().sessions.is_empty());
        assert_eq!(state.complete_at, complete_at);
        assert!(state.diagnostic.is_none());
        let cursor = state.snapshot.as_ref().unwrap().cursor.clone();
        let mut foreign = key;
        foreign.workspace.workspace = WorkspaceId::parse("foreign").unwrap();
        let event = morino_api::events::Event {
            cursor: EventCursor {
                revision: cursor.revision + 1,
                ..cursor.clone()
            },
            value: BackendEvent::SessionRemoved(foreign),
            viewport_publication: None,
        };
        assert!(
            state
                .event(&event, &backend.workspace, &backend.service)
                .is_err()
        );
        assert_eq!(state.snapshot.as_ref().unwrap().cursor, cursor);
    }

    #[test]
    fn permission_response_interest_tracks_a_usable_shared_client_not_subscription_replacement() {
        let backend = CommandBackend::new(4);
        let mut first = backend.client();
        assert_eq!(backend.permission_consumer.current(), None);
        first.bootstrap().unwrap();
        let epoch = backend.permission_consumer.current().unwrap();
        let mut second = backend.client();
        second.bootstrap().unwrap();
        first.refresh_observations();
        assert_eq!(backend.permission_consumer.current(), Some(epoch));
        first.bootstrap().unwrap();
        assert_eq!(backend.permission_consumer.current(), Some(epoch));
        drop(second);
        assert_eq!(backend.permission_consumer.current(), Some(epoch));
        backend.hub.close().unwrap();
        assert!(matches!(
            first.poll_observation().unwrap(),
            ClientObservation::Closed
        ));
        assert_eq!(backend.permission_consumer.current(), None);
        drop(first);
    }

    #[test]
    fn readonly_mode_withdraws_permission_consumer_blocks_reacquire_and_ignores_late_registration() {
        let backend = CommandBackend::new(4);
        backend.permission_pending.store(true, Ordering::SeqCst);
        let mut client = backend.client();
        client.bootstrap().unwrap();
        assert_eq!(backend.permission_requests.load(Ordering::SeqCst), 1);
        assert!(client.permission_request.is_some());
        assert!(backend.permission_consumer.current().is_none());

        // Switching to ReadOnly drops the in-flight request while keeping observations live.
        client.set_response_mode(super::ResponseMode::ReadOnly);
        assert_eq!(backend.permission_withdrawals.load(Ordering::SeqCst), 1);
        assert!(client.permission_request.is_none());
        assert!(client.permission_consumer.is_none());
        assert!(!client.closed);
        assert!(client.subscription.is_some());

        // Even if the deferred request becomes ready now, polling in ReadOnly never acquires it.
        backend.permission_pending.store(false, Ordering::SeqCst);
        backend.publish();
        assert!(matches!(
            client.poll_observation().unwrap(),
            ClientObservation::Event(_)
        ));
        assert_eq!(backend.permission_requests.load(Ordering::SeqCst), 1);
        assert!(backend.permission_consumer.current().is_none());

        // Returning to Interactive re-acquires cleanly; switching back to ReadOnly revokes again.
        client.set_response_mode(super::ResponseMode::Interactive);
        assert_eq!(backend.permission_requests.load(Ordering::SeqCst), 2);
        assert!(client.permission_consumer.is_some());
        assert!(backend.permission_consumer.current().is_some());

        // Simulate a stale in-flight registration from an older generation: must be dropped.
        let stale_consumer = backend.permission_consumer.clone();
        client.permission_consumer = None;
        client.permission_request = Some(PermissionConsumerRequest::ready(
            stale_consumer.acquire(),
        ));
        client.permission_request_generation = Some(client.response_generation.wrapping_sub(1));
        backend.publish();
        assert!(matches!(
            client.poll_observation().unwrap(),
            ClientObservation::Event(_)
        ));
        assert!(client.permission_consumer.is_none());
        assert!(client.permission_request.is_none());
    }

    #[test]
    fn pending_permission_registration_keeps_observations_live_without_early_authority() {
        let backend = CommandBackend::new(4);
        backend.permission_pending.store(true, Ordering::SeqCst);
        let mut client = backend.client();
        client.bootstrap().unwrap();
        assert_eq!(backend.permission_requests.load(Ordering::SeqCst), 1);
        assert!(backend.permission_consumer.current().is_none());
        backend.publish();
        assert!(matches!(
            client.poll_observation().unwrap(),
            ClientObservation::Event(_)
        ));
        client.refresh_observations();
        client.bootstrap().unwrap();
        assert_eq!(backend.permission_requests.load(Ordering::SeqCst), 1);
        assert!(backend.permission_consumer.current().is_none());
        backend.permission_pending.store(false, Ordering::SeqCst);
        client.poll_observation().unwrap();
        assert!(backend.permission_consumer.current().is_some());
        drop(client);
        assert!(backend.permission_consumer.current().is_none());
    }

    #[test]
    fn terminal_observation_withdraws_pending_permission_registration_without_reopening_it() {
        for termination in ["closed", "released", "refused", "dropped"] {
            let backend = CommandBackend::new(4);
            backend.permission_pending.store(true, Ordering::SeqCst);
            let mut client = backend.client();
            client.bootstrap().unwrap();
            match termination {
                "closed" => {
                    backend.close_observations();
                    assert!(matches!(
                        client.poll_observation().unwrap(),
                        ClientObservation::Closed
                    ));
                }
                "released" => {
                    backend
                        .publish_event(BackendEvent::WorkspaceReleased(backend.workspace.clone()));
                    assert!(matches!(
                        client.poll_observation().unwrap(),
                        ClientObservation::Event(_)
                    ));
                }
                "refused" => {
                    backend
                        .permission_poll_failure
                        .store(true, Ordering::SeqCst);
                    assert_eq!(
                        client.poll_observation().err().unwrap().code,
                        ErrorCode::ReadFailed
                    );
                }
                "dropped" => {}
                _ => unreachable!(),
            }
            if termination != "dropped" {
                assert_eq!(backend.permission_withdrawals.load(Ordering::SeqCst), 1);
                backend.permission_pending.store(false, Ordering::SeqCst);
                let _ = client.poll_observation();
                assert_eq!(backend.permission_requests.load(Ordering::SeqCst), 1);
                assert!(backend.permission_consumer.current().is_none());
            }
            if termination == "released" || termination == "refused" {
                backend
                    .permission_poll_failure
                    .store(false, Ordering::SeqCst);
                client.refresh_observations();
                client.bootstrap().unwrap();
                assert_eq!(backend.permission_requests.load(Ordering::SeqCst), 2);
                assert!(backend.permission_consumer.current().is_some());
            }
            drop(client);
            assert_eq!(backend.permission_withdrawals.load(Ordering::SeqCst), 1);
            assert!(backend.permission_consumer.current().is_none());
        }
    }

    pub(crate) struct CommandBackend {
        pub(in crate::controller) service: ServiceId,
        pub(crate) workspace: WorkspaceKey,
        hub: EventHub<BackendSnapshot, BackendEvent>,
        queue: RequestQueue<Command, CommandResult>,
        receiver: Mutex<RequestReceiver<Command, CommandResult>>,
        query_queue: RequestQueue<Query, QueryResult>,
        query_receiver: Mutex<RequestReceiver<Query, QueryResult>>,
        original_commands: Mutex<HashMap<RequestId, Completion<CommandResult>>>,
        close_preparations: Mutex<HashSet<RequestId>>,
        pub(in crate::controller) close_cancellations:
            Mutex<Vec<(RequestId, RequestPhase, Cancellation)>>,
        pub(in crate::controller) admitted: AtomicUsize,
        busy_bootstrap: AtomicBool,
        permission_consumer: PermissionConsumer,
        permission_pending: Arc<AtomicBool>,
        permission_poll_failure: Arc<AtomicBool>,
        permission_requests: AtomicUsize,
        permission_withdrawals: Arc<AtomicUsize>,
        pub(in crate::controller) recovery_owners: Mutex<Vec<QueueRecoveryOwner>>,
        pub(in crate::controller) command_scopes: Mutex<Vec<Option<OperationOrigin>>>,
    }

    impl CommandBackend {
        pub(in crate::controller) fn mutate_session(
            &self,
            id: &SessionId,
            mutate: impl FnOnce(&mut SessionSnapshot),
        ) {
            self.hub
                .publish(|snapshot| {
                    let session = snapshot
                        .sessions
                        .iter_mut()
                        .find(|s| s.key.session == *id)
                        .unwrap();
                    mutate(Arc::make_mut(session));
                    BackendEvent::SessionChanged(session.clone())
                })
                .unwrap();
        }

        #[cfg(test)]
    pub(crate) fn new(capacity: usize) -> Arc<Self> {
            let backend = BackendId::parse("typed-execution").unwrap();
            Self::for_workspace(
                capacity,
                WorkspaceKey {
                    backend,
                    workspace: WorkspaceId::parse("workspace").unwrap(),
                },
            )
        }

        pub(crate) fn for_workspace(capacity: usize, workspace: WorkspaceKey) -> Arc<Self> {
            let service = ServiceId {
                backend: workspace.backend.clone(),
                epoch: 61,
            };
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
                        WorkspaceNaming::user(),
                    )]),
                    projects: Vec::new(),
                    workspaces: vec![WorkspaceDefinition {
                        id: workspace.workspace.clone(),
                        project_id: ProjectId::from_persisted_path(Path::new("/workspace"))
                            .unwrap(),
                        checkout: None,
                        name: "Typed project".into(),
                        session_ids: Vec::new(),
                    }],
                },
                sessions: Vec::new(),
            };
            let hub = EventHub::new(service.clone(), snapshot);
            let sequence = RequestSequence::new(service.clone());
            let (queue, receiver) = RequestQueue::bounded_with_sequence(
                sequence.clone(),
                NonZeroUsize::new(capacity).unwrap(),
            );
            let (query_queue, query_receiver) =
                RequestQueue::bounded_with_sequence(sequence, NonZeroUsize::new(capacity).unwrap());
            Arc::new(Self {
                service,
                workspace,
                hub,
                queue,
                receiver: Mutex::new(receiver),
                query_queue,
                query_receiver: Mutex::new(query_receiver),
                original_commands: Mutex::new(Default::default()),
                close_preparations: Mutex::new(Default::default()),
                close_cancellations: Mutex::new(Default::default()),
                admitted: AtomicUsize::new(0),
                busy_bootstrap: AtomicBool::new(false),
                permission_consumer: Default::default(),
                permission_pending: Arc::new(AtomicBool::new(false)),
                permission_poll_failure: Arc::new(AtomicBool::new(false)),
                permission_requests: AtomicUsize::new(0),
                permission_withdrawals: Arc::new(AtomicUsize::new(0)),
                recovery_owners: Mutex::new(Vec::new()),
                command_scopes: Mutex::new(Vec::new()),
            })
        }
        fn client(self: &Arc<Self>) -> WorkspaceClient {
            let backend: BackendHandle = self.clone();
            WorkspaceClient::new(backend, self.workspace.clone(), None).unwrap()
        }
        pub(crate) fn session(&self, id: &str) -> SessionKey {
            SessionKey {
                workspace: self.workspace.clone(),
                session: SessionId::new(id),
            }
        }
        pub(crate) fn try_next(&self) -> Option<AdmittedRequest<Command, CommandResult>> {
            let admitted = self.receiver.lock().unwrap().try_recv().ok()?;
            assert!(admitted.completion.begin_execution().unwrap());
            Some(admitted)
        }
        fn publish(&self) {
            self.hub
                .publish(|_| BackendEvent::Diagnostic {
                    resource: ResourceKey::Workspace(self.workspace.clone()),
                    error: BackendError::new(ErrorCode::ReadFailed, "observation only"),
                })
                .unwrap();
        }

        pub(in crate::controller) fn publish_event(&self, event: BackendEvent) {
            self.hub.publish(|_| event).unwrap();
        }

        pub(in crate::controller) fn close_observations(&self) {
            self.hub.close().unwrap();
        }

        pub(crate) fn publish_session(
            &self,
            summary: SessionSummary,
            history_loading: bool,
            failure: Option<BackendError>,
        ) {
            self.publish_session_generation(summary, history_loading, failure, Some(41));
        }

        pub(crate) fn publish_session_generation(
            &self,
            summary: SessionSummary,
            history_loading: bool,
            failure: Option<BackendError>,
            generation: Option<u64>,
        ) {
            let snapshot = SessionSnapshot {
                reading_window: None,
                read_state: Default::default(),
                key: self.session(&summary.id.0),
                generation,
                input_capabilities: Some(InputCapabilities::new(true, true, true)),
                permissions: Vec::new(),
                permission_timeout: None,
                commands: None,
                transition_prepared: false,
                summary,
                opening: Some(OpeningSnapshot {
                    incarnation: 1,
                    history_loading,
                    history_error: None,
                    source_revision: 0,
                }),
                extension_request_version: None,
                editor_text: None,
                queue: Vec::new(),
                queue_state: None,
                revision: 0,
                transcript: TranscriptSnapshot {
                    sources: 0,
                    stream: 0,
                    active: None,
                    retained: None,
                    completed: Vec::new(),
                },
                conversation: (&ConversationState::default()).into(),
                settings: SettingsSnapshot {
                    failure,
                    catalog_loaded: true,
                    ..Default::default()
                },
                runtime: RuntimeState::Idle,
            };
            let snapshot = Arc::new(snapshot);
            self.hub
                .publish(|state| {
                    state
                        .sessions
                        .retain(|previous| previous.key != snapshot.key);
                    state.sessions.push(snapshot.clone());
                    BackendEvent::SessionChanged(snapshot)
                })
                .unwrap();
        }
    }
    impl Backend for CommandBackend {
        fn queue_recovery_consumer(
            &self,
            workspace: &WorkspaceKey,
        ) -> Result<QueueRecoveryConsumer, BackendError> {
            assert_eq!(workspace, &self.workspace);
            let queue = self.queue.clone();
            let owner = QueueRecoveryOwner::default();
            self.recovery_owners.lock().unwrap().push(owner.clone());
            let release = owner.clone();
            Ok(QueueRecoveryConsumer::new(
                move |command| {
                    assert!(matches!(
                        &command,
                        Command::ClaimQueueRecovery { .. }
                            | Command::AcknowledgeQueueRecovery { .. }
                    ));
                    owner
                        .admit(|| queue.submit(command))
                        .expect("live fixture consumer")
                },
                move || release.revoke(),
            ))
        }
        fn permission_consumer(
            &self,
            workspace: &WorkspaceKey,
        ) -> Result<PermissionConsumerGuard, BackendError> {
            self.service.validate_workspace(workspace)?;
            Ok(self.permission_consumer.acquire())
        }
        fn request_permission_consumer(
            &self,
            workspace: &WorkspaceKey,
            _wake: Option<Wake>,
        ) -> Result<PermissionConsumerRequest, BackendError> {
            self.service.validate_workspace(workspace)?;
            self.permission_requests.fetch_add(1, Ordering::SeqCst);
            if !self.permission_pending.load(Ordering::SeqCst) {
                return Ok(PermissionConsumerRequest::ready(
                    self.permission_consumer.acquire(),
                ));
            }
            let pending = self.permission_pending.clone();
            let failure = self.permission_poll_failure.clone();
            let consumer = self.permission_consumer.clone();
            let withdrawals = self.permission_withdrawals.clone();
            Ok(PermissionConsumerRequest::new(
                move || {
                    if failure.load(Ordering::SeqCst) {
                        return Err(BackendError::new(
                            ErrorCode::ReadFailed,
                            "permission registration refused",
                        ));
                    }
                    Ok((!pending.load(Ordering::SeqCst)).then(|| consumer.acquire()))
                },
                move || {
                    withdrawals.fetch_add(1, Ordering::SeqCst);
                },
            ))
        }
        fn new_subagent_inspection(
            &self,
            target: SubagentInspectionTarget,
            lines: usize,
        ) -> Result<SubagentInspectionRequest, BackendError> {
            let request = match target {
                SubagentInspectionTarget::Observation(target) => {
                    morino_pi::protocol::subagents::observation::new_inspection_request(
                        target, lines,
                    )
                    .map(SubagentInspectionRequest::Observation)
                }
            };
            request.map_err(|message| BackendError::new(ErrorCode::InvalidInput, message))
        }

        fn new_subagent_steering(
            &self,
            target: ObservationTarget,
            text: String,
        ) -> Result<ObservationSteerRequest, BackendError> {
            morino_pi::protocol::subagents::observation::new_steer_request(target, text)
                .map_err(|message| BackendError::new(ErrorCode::InvalidInput, message))
        }

        fn identity(&self) -> ServiceId {
            self.service.clone()
        }
        fn capabilities(&self) -> Capabilities {
            Capabilities {
                sessions: true,
                settings: true,
                extensions: true,
                files: false,
                file_save: false,
                workspace_registry: false,
                request_capacity: NonZeroUsize::new(256).unwrap(),
                subscription_capacity: NonZeroUsize::new(1).unwrap(),
                lifetime: LocalLifetimePolicy::desktop(),
            }
        }
        fn command(&self, command: Command) -> Result<RequestHandle<CommandResult>, BackendError> {
            self.command_scopes
                .lock()
                .unwrap()
                .push(LogScope::capture().map(|scope| scope.origin()));
            let close_preparation = matches!(&command, Command::PrepareSessionCloseAtBy { .. });
            let (handle, completion) = self.queue.admit(command)?;
            self.original_commands
                .lock()
                .unwrap()
                .insert(handle.id().clone(), completion);
            if close_preparation {
                self.close_preparations
                    .lock()
                    .unwrap()
                    .insert(handle.id().clone());
            }
            self.admitted.fetch_add(1, Ordering::SeqCst);
            Ok(handle)
        }
        fn query(&self, query: Query) -> Result<RequestHandle<QueryResult>, BackendError> {
            let Query::RequestOutcome { ref request } = query else {
                panic!("command completion must not rediscover or replace an original request");
            };
            self.service.validate_request(request)?;
            let originals = self.original_commands.lock().unwrap();
            let original = originals
                .get(request)
                .expect("query must address an owned original command");
            // Predecessor unit fixture: correlate the actual original Completion,
            // including its phase/result, rather than inventing admission evidence.
            let outcome = match original.handle().try_poll()? {
                RequestPoll::Pending => RetainedOutcome::Pending(original.phase()?),
                RequestPoll::Ready(result) => RetainedOutcome::Command(result.map(Box::new)),
            };
            let handle = self.query_queue.submit(query)?;
            let admitted = self.query_receiver.lock().unwrap().try_recv().unwrap();
            assert!(admitted.completion.begin_execution()?);
            admitted
                .completion
                .complete(Ok(QueryResult::RequestOutcome(outcome)))?;
            Ok(handle)
        }
        fn snapshot_subscribe(
            &self,
            _: Vec<ResourceKey>,
            wake: Option<Wake>,
        ) -> Result<SnapshotSubscription, BackendError> {
            let bootstrap = if self.busy_bootstrap.load(Ordering::SeqCst) {
                let mut captured = None;
                self.hub.publish(|snapshot| {
                    captured = Some(
                        self.hub
                            .snapshot_subscribe(NonZeroUsize::new(1).unwrap(), wake),
                    );
                    BackendEvent::RegistryChanged(snapshot.registry.clone())
                })?;
                captured.unwrap()?
            } else {
                self.hub
                    .snapshot_subscribe(NonZeroUsize::new(1).unwrap(), wake)?
            };
            let mut snapshot = bootstrap.snapshot;
            snapshot.cursor = bootstrap.cursor;
            Ok(SnapshotSubscription {
                snapshot,
                subscription: bootstrap.subscription,
            })
        }
        fn cancel(&self, request: &RequestId) -> Result<Cancellation, BackendError> {
            self.service.validate_request(request)?;
            assert!(
                self.close_preparations.lock().unwrap().contains(request),
                "observation replacement cannot cancel admitted execution"
            );
            // Use the actual original phase. next() already began execution in the
            // late-token control, so cancellation is OutcomeUncertain; execution
            // alone is not downstream acceptance and no outcome is fabricated.
            let original = self
                .original_commands
                .lock()
                .unwrap()
                .get(request)
                .cloned()
                .expect("exact original close preparation");
            let phase = original.phase()?;
            let cancellation = original.cancel()?;
            self.close_cancellations
                .lock()
                .unwrap()
                .push((request.clone(), phase, cancellation));
            Ok(cancellation)
        }
    }
}
