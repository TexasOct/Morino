use std::{
    num::NonZeroUsize,
    path::Path,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
};

use octarium_api::{
    Backend, BackendError, BackendHandle, BackendId, BackendSnapshot, Cancellation, Capabilities,
    Command, CommandResult, ErrorCode, LocalLifetimePolicy, Query, QueryResult, RequestHandle,
    RequestId, ServiceId, SessionKey, SnapshotSubscription, Wake, WorkspaceKey,
    events::{BackendEvent, EventHub},
    identity::{EventCursor, ResourceKey},
    requests::{
        AdmittedRequest, Completion, RequestQueue, RequestReceiver, RequestSequence,
        RetainedOutcome,
    },
    snapshots::RegistrySnapshot,
};
use octarium_domain::{
    SessionId,
    workspace::{ProjectId, WorkspaceDefinition, WorkspaceId},
};

use super::{ClientObservation, WorkspaceClient};

#[test]
fn dormant_session_removal_updates_membership_without_a_diagnostic_or_stream_reset() {
    let backend = CommandBackend::new(4);
    let key = backend.session("dormant");
    let mut dormant = crate::controller::drafts::composer::test_snapshot(&key);
    dormant.generation = None;
    backend.publish_session_generation(dormant.summary, false, None, None);
    let mut client = backend.client();
    let initial = client.bootstrap().unwrap();
    let mut state = super::super::WorkspaceState::default();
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
    let event = octarium_api::events::Event {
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
                backend.publish_event(BackendEvent::WorkspaceReleased(backend.workspace.clone()));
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
    original_commands: Mutex<std::collections::HashMap<RequestId, Completion<CommandResult>>>,
    close_preparations: Mutex<std::collections::HashSet<RequestId>>,
    pub(in crate::controller) close_cancellations: Mutex<
        Vec<(
            RequestId,
            octarium_api::requests::RequestPhase,
            Cancellation,
        )>,
    >,
    pub(in crate::controller) admitted: AtomicUsize,
    busy_bootstrap: AtomicBool,
    permission_consumer: octarium_domain::session::permission::PermissionConsumer,
    permission_pending: Arc<AtomicBool>,
    permission_poll_failure: Arc<AtomicBool>,
    permission_requests: AtomicUsize,
    permission_withdrawals: Arc<AtomicUsize>,
    pub(in crate::controller) recovery_owners: Mutex<Vec<octarium_api::QueueRecoveryOwner>>,
    pub(in crate::controller) command_scopes: Mutex<Vec<Option<octarium_logging::OperationOrigin>>>,
}

impl CommandBackend {
    pub(in crate::controller) fn mutate_session(
        &self,
        id: &SessionId,
        mutate: impl FnOnce(&mut octarium_api::snapshots::SessionSnapshot),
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
                workspace_naming: std::collections::HashMap::from([(
                    workspace.workspace.clone(),
                    octarium_domain::workspace::WorkspaceNaming::user(),
                )]),
                projects: Vec::new(),
                workspaces: vec![WorkspaceDefinition {
                    id: workspace.workspace.clone(),
                    project_id: ProjectId::from_persisted_path(Path::new("/workspace")).unwrap(),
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
        summary: octarium_domain::SessionSummary,
        history_loading: bool,
        failure: Option<BackendError>,
    ) {
        self.publish_session_generation(summary, history_loading, failure, Some(41));
    }

    pub(crate) fn publish_session_generation(
        &self,
        summary: octarium_domain::SessionSummary,
        history_loading: bool,
        failure: Option<BackendError>,
        generation: Option<u64>,
    ) {
        let snapshot = octarium_api::snapshots::SessionSnapshot {
            reading_window: None,
            read_state: Default::default(),
            key: self.session(&summary.id.0),
            generation,
            input_capabilities: Some(octarium_api::snapshots::InputCapabilities::new(
                true, true, true,
            )),
            permissions: Vec::new(),
            permission_timeout: None,
            commands: None,
            transition_prepared: false,
            summary,
            opening: Some(octarium_api::snapshots::OpeningSnapshot {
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
            transcript: octarium_domain::session::provenance::TranscriptSnapshot {
                sources: 0,
                stream: 0,
                active: None,
                retained: None,
                completed: Vec::new(),
            },
            conversation: (&octarium_domain::ConversationState::default()).into(),
            settings: octarium_api::snapshots::SettingsSnapshot {
                failure,
                catalog_loaded: true,
                ..Default::default()
            },
            runtime: octarium_domain::RuntimeState::Idle,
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
    ) -> Result<octarium_api::QueueRecoveryConsumer, BackendError> {
        assert_eq!(workspace, &self.workspace);
        let queue = self.queue.clone();
        let owner = octarium_api::QueueRecoveryOwner::default();
        self.recovery_owners.lock().unwrap().push(owner.clone());
        let release = owner.clone();
        Ok(octarium_api::QueueRecoveryConsumer::new(
            move |command| {
                assert!(matches!(
                    &command,
                    Command::ClaimQueueRecovery { .. } | Command::AcknowledgeQueueRecovery { .. }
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
    ) -> Result<octarium_domain::session::permission::PermissionConsumerGuard, BackendError> {
        self.service.validate_workspace(workspace)?;
        Ok(self.permission_consumer.acquire())
    }
    fn request_permission_consumer(
        &self,
        workspace: &WorkspaceKey,
        _wake: Option<Wake>,
    ) -> Result<octarium_api::PermissionConsumerRequest, BackendError> {
        self.service.validate_workspace(workspace)?;
        self.permission_requests.fetch_add(1, Ordering::SeqCst);
        if !self.permission_pending.load(Ordering::SeqCst) {
            return Ok(octarium_api::PermissionConsumerRequest::ready(
                self.permission_consumer.acquire(),
            ));
        }
        let pending = self.permission_pending.clone();
        let failure = self.permission_poll_failure.clone();
        let consumer = self.permission_consumer.clone();
        let withdrawals = self.permission_withdrawals.clone();
        Ok(octarium_api::PermissionConsumerRequest::new(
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
        target: octarium_domain::session::subagents::SubagentInspectionTarget,
        lines: usize,
    ) -> Result<octarium_domain::session::subagents::SubagentInspectionRequest, BackendError> {
        use octarium_domain::session::subagents::{
            SubagentInspectionRequest, SubagentInspectionTarget,
        };
        let request = match target {
            SubagentInspectionTarget::Observation(target) => {
                octarium_pi::protocol::subagents::observation::new_inspection_request(target, lines)
                    .map(SubagentInspectionRequest::Observation)
            }
        };
        request.map_err(|message| BackendError::new(ErrorCode::InvalidInput, message))
    }

    fn new_subagent_steering(
        &self,
        target: octarium_domain::session::subagents::observation::ObservationTarget,
        text: String,
    ) -> Result<
        octarium_domain::session::subagents::observation::ObservationSteerRequest,
        BackendError,
    > {
        octarium_pi::protocol::subagents::observation::new_steer_request(target, text)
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
            .push(octarium_logging::LogScope::capture().map(|scope| scope.origin()));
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
            octarium_api::RequestPoll::Pending => RetainedOutcome::Pending(original.phase()?),
            octarium_api::RequestPoll::Ready(result) => {
                RetainedOutcome::Command(result.map(Box::new))
            }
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
