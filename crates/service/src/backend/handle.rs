use std::{
    collections::{HashMap, HashSet, VecDeque},
    num::{NonZeroU64, NonZeroUsize},
    ops::{Deref, DerefMut},
    sync::{Arc, Mutex, MutexGuard, PoisonError, atomic::AtomicU64},
    time::Instant,
};

use octarium_agent_protocol::{AgentProfile, Capability};
use octarium_api::{
    self as api, Backend, BackendError, BackendHandle, BackendSnapshot, Cancellation, Capabilities,
    Command, CommandResult, ErrorCode, PermissionDecisionOwner, Query, QueryResult,
    QueueRecoveryConsumer, QueueRecoveryOwner, SessionCloseOwner, SnapshotSubscription,
    backend::HistoryPageOwner,
    events::{BackendEvent, EventHub},
    identity::{BackendId, RequestId, ResourceKey, ServiceId, SessionKey, WorkspaceKey},
    observe::summary::ResidentSubscription,
    requests::RequestQueue,
    snapshots::{SessionDetailSubscription, ViewportSource},
};
use octarium_domain::session::{
    permission::{PermissionConsumer, PermissionConsumerGuard},
    subagents::{
        SubagentInspectionRequest, SubagentInspectionTarget,
        observation::{ObservationSteerRequest, ObservationTarget},
    },
};
use octarium_sessions::{agents::SessionAgentDirectory, resource::ViewportCustody};

use super::{
    CommandRequest, OwnedQuery, QueryCompletion, QueryRequest, lifecycle, provisioning, queue,
    session, summaries, terminal,
};
use crate::{
    OUTCOME_CAPACITY, SUBSCRIPTION_CAPACITY, backend::queue::completion::CommandCompletion,
};

/// Read-only identity shared with every clone of the handle.
pub(crate) struct ServiceIdentity {
    pub(super) service: ServiceId,
    pub(super) capabilities: Capabilities,
}

/// Shared handle state: bounded queues, the event hub, and the completion
/// registry used by `cancel` and `RequestOutcome` lookups.
pub(crate) struct Inner {
    pub(super) permission_consumer: PermissionConsumer,
    pub(super) terminal_ingress: terminal::Sender,
    pub(super) reserved_ingress: provisioning::Sender,
    pub(super) terminal_sequence: AtomicU64,
    pub(super) agents: Option<Arc<dyn SessionAgentDirectory>>,
    pub(super) workspace: WorkspaceKey,
    pub(super) profile: Option<Arc<dyn AgentProfile>>,
    pub(super) command_started: Arc<Mutex<HashMap<RequestId, Instant>>>,
    pub(super) identity: ServiceIdentity,
    pub(super) requests: RequestQueue<Command, CommandResult>,
    pub(super) query_queue: RequestQueue<OwnedQuery, QueryResult>,
    pub(super) hub: EventHub<Published, BackendEvent>,
    pub(super) summaries: summaries::ResidentHub,
    pub(super) command_completions: Mutex<HashMap<RequestId, CommandCompletion>>,
    pub(super) query_completions: Mutex<QueryCompletions>,
    pub(super) admission: Mutex<lifecycle::Admission>,
}

#[derive(Default)]
pub(super) struct QueryCompletions {
    pub(super) active: HashMap<RequestId, QueryCompletion>,
    terminal: HashSet<RequestId>,
    order: VecDeque<RequestId>,
}

impl QueryCompletions {
    pub(super) fn reclaim(&mut self) {
        use octarium_api::requests::RequestPhase;
        self.active.retain(|id, completion| {
            if !matches!(completion.phase(), Ok(RequestPhase::Completed)) {
                return true;
            }
            self.terminal.insert(id.clone());
            self.order.push_back(id.clone());
            if self.order.len() > OUTCOME_CAPACITY {
                self.terminal
                    .remove(&self.order.pop_front().expect("terminal entry"));
            }
            false
        });
    }
}

/// Host-only stamps commit with session rows under the hub publication lock.
#[derive(Clone)]
pub(super) struct Published {
    pub(super) snapshot: BackendSnapshot,
    pub(super) detail_sources: HashMap<SessionKey, DetailSource>,
}

#[derive(Clone)]
pub(super) struct DetailSource {
    pub(super) membership: u64,
    pub(super) publication: NonZeroU64,
    pub(super) custody: Option<ViewportCustody>,
}

impl Deref for Published {
    type Target = BackendSnapshot;
    fn deref(&self) -> &Self::Target {
        &self.snapshot
    }
}

impl DerefMut for Published {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.snapshot
    }
}

/// The local backend handle. Cloneable through [`LocalBackend::handle`].
pub struct LocalBackend {
    pub(super) inner: Arc<Inner>,
}

impl LocalBackend {
    #[cfg(any(test, feature = "test-support"))]
    pub fn test_with_admission_held(&self, held: impl FnOnce(Self)) -> Result<(), BackendError> {
        let guard = self
            .inner
            .admission
            .try_lock()
            .map_err(lifecycle::lock_error)?;
        held(Self {
            inner: Arc::clone(&self.inner),
        });
        drop(guard);
        Ok(())
    }
    /// Shared, transport-independent handle for UI capabilities.
    pub fn handle(&self) -> BackendHandle {
        Arc::new(Self {
            inner: Arc::clone(&self.inner),
        })
    }

    pub(in crate::backend) fn lock_command_completions(
        &self,
    ) -> MutexGuard<'_, HashMap<RequestId, CommandCompletion>> {
        self.inner
            .command_completions
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    fn lock_query_completions(&self) -> MutexGuard<'_, QueryCompletions> {
        self.inner
            .query_completions
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }
}

impl Backend for LocalBackend {
    fn new_subagent_inspection_for(
        &self,
        owner: &SessionKey,
        target: SubagentInspectionTarget,
        lines: usize,
    ) -> Result<SubagentInspectionRequest, BackendError> {
        if owner.workspace != self.inner.workspace {
            return Err(BackendError::new(
                ErrorCode::WrongBackend,
                "foreign session owner",
            ));
        }
        let Some(directory) = &self.inner.agents else {
            return self.new_subagent_inspection(target, lines);
        };
        directory
            .profile(&owner.session)
            .filter(|profile| profile.capabilities().supports(Capability::SubagentControl))
            .ok_or_else(|| {
                BackendError::new(
                    ErrorCode::Unsupported,
                    "agent does not support active subagent requests",
                )
            })?
            .new_subagent_inspection(target, lines)
            .map_err(|message| BackendError::new(ErrorCode::InvalidInput, message))
    }
    fn new_subagent_steering_for(
        &self,
        owner: &SessionKey,
        target: ObservationTarget,
        text: String,
    ) -> Result<ObservationSteerRequest, BackendError> {
        if owner.workspace != self.inner.workspace {
            return Err(BackendError::new(
                ErrorCode::WrongBackend,
                "foreign session owner",
            ));
        }
        let Some(directory) = &self.inner.agents else {
            return self.new_subagent_steering(target, text);
        };
        directory
            .profile(&owner.session)
            .filter(|profile| profile.capabilities().supports(Capability::SubagentControl))
            .ok_or_else(|| {
                BackendError::new(
                    ErrorCode::Unsupported,
                    "agent does not support active subagent requests",
                )
            })?
            .new_subagent_steering(target, text)
            .map_err(|message| BackendError::new(ErrorCode::InvalidInput, message))
    }
    fn new_subagent_inspection(
        &self,
        target: SubagentInspectionTarget,
        lines: usize,
    ) -> Result<SubagentInspectionRequest, BackendError> {
        self.inner
            .profile
            .as_ref()
            .filter(|profile| profile.capabilities().supports(Capability::SubagentControl))
            .ok_or_else(|| {
                BackendError::new(
                    ErrorCode::Unsupported,
                    "agent does not support active subagent requests",
                )
            })?
            .new_subagent_inspection(target, lines)
            .map_err(|message| BackendError::new(ErrorCode::InvalidInput, message))
    }

    fn new_subagent_steering(
        &self,
        target: ObservationTarget,
        text: String,
    ) -> Result<ObservationSteerRequest, BackendError> {
        self.inner
            .profile
            .as_ref()
            .filter(|profile| profile.capabilities().supports(Capability::SubagentControl))
            .ok_or_else(|| {
                BackendError::new(
                    ErrorCode::Unsupported,
                    "agent does not support active subagent requests",
                )
            })?
            .new_subagent_steering(target, text)
            .map_err(|message| BackendError::new(ErrorCode::InvalidInput, message))
    }

    fn permission_consumer(
        &self,
        workspace: &WorkspaceKey,
    ) -> Result<PermissionConsumerGuard, BackendError> {
        if workspace != &self.inner.workspace {
            return Err(BackendError::new(
                ErrorCode::Rejected,
                "permission consumer belongs to another workspace",
            ));
        }
        let admission = self
            .inner
            .admission
            .try_lock()
            .map_err(lifecycle::lock_error)?;
        admission.require_active()?;
        Ok(self.inner.permission_consumer.acquire())
    }
    fn identity(&self) -> ServiceId {
        self.inner.identity.service.clone()
    }

    fn resident_summaries(
        &self,
        wake: Option<api::Wake>,
    ) -> Result<ResidentSubscription, BackendError> {
        self.inner.summaries.subscribe(wake)
    }
    fn capabilities(&self) -> Capabilities {
        self.inner.identity.capabilities.clone()
    }

    fn supports_strict_history_anchor(&self) -> bool {
        true
    }

    fn command(&self, command: Command) -> Result<CommandRequest, BackendError> {
        if matches!(
            &command,
            Command::ClaimQueueRecovery { .. } | Command::AcknowledgeQueueRecovery { .. }
        ) {
            return Err(queue::withdrawn());
        }
        self.admit_owned_command(command, None, None, None)
    }

    fn session_close_command(
        &self,
        command: Command,
        owner: SessionCloseOwner,
    ) -> Result<CommandRequest, BackendError> {
        if !lifecycle::is_session_close(&command) {
            return Err(BackendError::new(
                ErrorCode::InvalidInput,
                "not a session-close command",
            ));
        }
        if owner.is_revoked() {
            return Err(lifecycle::revoked());
        }
        self.admit_owned_command(command, Some(owner), None, None)
    }

    fn permission_decision_command(
        &self,
        command: Command,
        owner: PermissionDecisionOwner,
    ) -> Result<CommandRequest, BackendError> {
        if !matches!(&command, Command::DecidePermission { .. }) {
            return Err(BackendError::new(
                ErrorCode::InvalidInput,
                "not a permission decision",
            ));
        }
        owner
            .admit(|| self.admit_owned_command(command, None, Some(owner.clone()), None))
            .ok_or_else(session::withdrawn)?
    }

    fn queue_recovery_consumer(
        &self,
        workspace: &WorkspaceKey,
    ) -> Result<QueueRecoveryConsumer, BackendError> {
        self.new_queue_recovery_consumer(workspace)
    }

    fn queue_recovery_command(
        &self,
        command: Command,
        owner: QueueRecoveryOwner,
    ) -> Result<CommandRequest, BackendError> {
        self.admit_queue_recovery(command, owner)
    }

    fn queue_control_command(
        &self,
        command: Command,
        preferred_recovery: Option<QueueRecoveryOwner>,
    ) -> Result<CommandRequest, BackendError> {
        self.admit_owned_command(command, None, None, preferred_recovery)
    }

    fn query(&self, query: Query) -> Result<QueryRequest, BackendError> {
        self.admit_query(query, None)
    }

    fn history_page_query(
        &self,
        query: Query,
        owner: HistoryPageOwner,
    ) -> Result<QueryRequest, BackendError> {
        if !matches!(
            query,
            Query::SessionHistoryPage { .. } | Query::SessionHistoryAround { .. }
        ) {
            return Err(BackendError::new(
                ErrorCode::InvalidInput,
                "not a history page query",
            ));
        }
        self.admit_query(query, Some(owner))
    }
    fn session_detail(
        &self,
        session: &SessionKey,
        membership_epoch: u64,
        wake: Option<api::events::Wake>,
    ) -> Result<SessionDetailSubscription, BackendError> {
        let admission = self
            .inner
            .admission
            .try_lock()
            .map_err(lifecycle::lock_error)?;
        admission.require_active()?;
        let key = session.clone();
        let bootstrap = self.inner.hub.snapshot_subscribe_filtered(
            NonZeroUsize::new(SUBSCRIPTION_CAPACITY).unwrap(),
            wake,
            move |event| match event {
                BackendEvent::SessionChanged(snapshot) => snapshot.key == key,
                BackendEvent::SessionReleased(lease) => lease.session == key,
                BackendEvent::SessionRemoved(removed) => *removed == key,
                BackendEvent::WorkspaceReleased(workspace) => *workspace == key.workspace,
                _ => false,
            },
            |published| {
                let row = published.sessions.iter().find(|row| row.key == *session);
                match row {
                    None => Err(BackendError::new(
                        ErrorCode::NotOpen,
                        "session detail is not retained",
                    )),
                    Some(row)
                        if let Some(source) = published.detail_sources.get(session)
                            && source.membership == membership_epoch =>
                    {
                        Ok((row.clone(), source.publication))
                    }
                    // A durable agent switch can commit before the worker republishes.
                    Some(_) => Err(BackendError::new(
                        ErrorCode::Busy,
                        "session detail membership is not yet projected",
                    )),
                }
            },
        )?;
        let (snapshot, publication) = bootstrap.snapshot?;
        Ok(SessionDetailSubscription {
            snapshot,
            publication,
            cursor: bootstrap.cursor,
            subscription: bootstrap.subscription,
        })
    }

    fn with_viewport_source(
        &self,
        session: &SessionKey,
        membership_epoch: u64,
        source: &ViewportSource,
        validated: &mut dyn FnMut(),
    ) -> Result<bool, BackendError> {
        if source.service != self.inner.identity.service {
            return Ok(false);
        }
        let admission = self
            .inner
            .admission
            .try_lock()
            .map_err(lifecycle::lock_error)?;
        admission.require_active()?;
        self.inner.hub.read_projected(|published| {
            published
                .detail_sources
                .get(session)
                .is_some_and(|current| {
                    current.membership == membership_epoch
                        && current.publication == source.publication
                        && current
                            .custody
                            .as_ref()
                            .is_some_and(|custody| custody.with_current(validated))
                })
        })
    }

    fn snapshot_subscribe(
        &self,
        _resources: Vec<ResourceKey>,
        wake: Option<api::events::Wake>,
    ) -> Result<SnapshotSubscription, BackendError> {
        let admission = self
            .inner
            .admission
            .try_lock()
            .map_err(lifecycle::lock_error)?;
        admission.require_active()?;
        let bootstrap = self
            .inner
            .hub
            .snapshot_subscribe(NonZeroUsize::new(SUBSCRIPTION_CAPACITY).unwrap(), wake)?;
        let mut snapshot = bootstrap.snapshot.snapshot;
        // The hub captures state, cursor and listener under one lock. Its
        // generic state does not update this embedded cursor during publish.
        snapshot.cursor = bootstrap.cursor;
        Ok(SnapshotSubscription {
            snapshot,
            subscription: bootstrap.subscription,
        })
    }

    fn cancel(&self, request: &RequestId) -> Result<Cancellation, BackendError> {
        self.inner.identity.service.validate_request(request)?;
        if let Some(completion) = self.lock_command_completions().get(request).cloned() {
            return completion.cancel();
        }
        let completion = {
            let queries = self.lock_query_completions();
            if queries.terminal.contains(request) {
                return Ok(Cancellation::AlreadyCompleted);
            }
            queries.active.get(request).cloned()
        };
        if let Some(completion) = completion {
            return completion.cancel();
        }
        Err(BackendError::new(
            ErrorCode::NotFound,
            "no retained request with this identity",
        ))
    }
}

/// Allocates a fresh service identity for one backend lifetime; see
/// [`octarium_api::identity::allocate_service_id`].
pub fn allocate_service_id(backend_id: BackendId) -> ServiceId {
    api::identity::allocate_service_id_or_panic(backend_id)
}

/// Fallible form used by the backend host, the git controller and desktop
/// startup, which must surface a structured error instead of panicking.
pub fn try_allocate_service_id(backend_id: BackendId) -> Result<ServiceId, BackendError> {
    api::identity::allocate_service_id(backend_id)
}

impl LocalBackend {
    fn admit_query(
        &self,
        query: Query,
        owner: Option<HistoryPageOwner>,
    ) -> Result<QueryRequest, BackendError> {
        let mut admission = self
            .inner
            .admission
            .try_lock()
            .map_err(lifecycle::lock_error)?;
        if admission.retired {
            return admission.query(query, &self.inner.identity.service);
        }
        if admission.retiring && !matches!(query, Query::RequestOutcome { .. }) {
            return Err(lifecycle::closed());
        }
        let mut completions = self
            .inner
            .query_completions
            .try_lock()
            .map_err(lifecycle::lock_error)?;
        let (handle, completion) = self.inner.query_queue.admit((query, owner))?;
        completions.active.insert(handle.id().clone(), completion);
        Ok(handle)
    }
}
