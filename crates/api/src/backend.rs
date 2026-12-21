use std::sync::Arc;

use crate::{
    capabilities::Capabilities,
    commands::{Command, CommandResult},
    error::{BackendError, ErrorCode},
    events::Wake,
    identity::{RequestId, ResourceKey, ServiceId, SessionKey, WorkspaceKey},
    permission::{PermissionConsumerRequest, PermissionDecisionOwner},
    queries::{Query, QueryResult},
    requests::{Cancellation, RequestHandle},
    session::{QueueRecoveryConsumer, QueueRecoveryOwner, SessionCloseOwner},
    snapshots::{SessionDetailSubscription, SnapshotSubscription, ViewportSource},
};

pub type BackendHandle = Arc<dyn Backend>;
/// Host-local history browsing custody. Never encoded in a wire request.
#[derive(Clone, Default)]
pub struct HistoryPageOwner(Arc<std::sync::atomic::AtomicBool>);

impl HistoryPageOwner {
    pub fn same_owner(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }

    pub fn is_open(&self) -> bool {
        !self.0.load(std::sync::atomic::Ordering::Acquire)
    }

    pub fn revoke(&self) {
        self.0.store(true, std::sync::atomic::Ordering::Release);
    }
}

/// Commands and queries perform admission only; execution and waiting belong to workers.
/// Typed request factories construct validated values without admitting execution.
pub trait Backend: Send + Sync {
    fn identity(&self) -> ServiceId;
    fn capabilities(&self) -> Capabilities;

    /// This backend can reject an unplaceable history anchor without an EOF fallback.
    fn supports_strict_history_anchor(&self) -> bool {
        false
    }
    /// Explicit response ownership, independent of event subscription or focus.
    /// Keep this guard on the retained client which can present and answer
    /// permission requests. Unsupported backends expose no responding interest.
    fn permission_consumer(
        &self,
        _workspace: &WorkspaceKey,
    ) -> Result<octarium_domain::session::permission::PermissionConsumerGuard, BackendError> {
        Err(BackendError::new(
            ErrorCode::Unsupported,
            "permission response consumer unavailable",
        ))
    }
    /// Begin response registration without waiting for remote IO. Pending
    /// interest is owned by the returned request; dropping it withdraws any
    /// unclaimed grant. Only a validated guard conveys responding authority.
    /// Local backends adapt their immediate factory; remote backends override.
    fn request_permission_consumer(
        &self,
        workspace: &WorkspaceKey,
        _wake: Option<Wake>,
    ) -> Result<PermissionConsumerRequest, BackendError> {
        self.permission_consumer(workspace)
            .map(PermissionConsumerRequest::ready)
    }
    /// Construct a validated typed request without admitting or executing it.
    /// The local producer owns protocol validation and identity allocation;
    /// clients never encode Pi commands. Remote adapters may refuse this seam.
    fn new_subagent_inspection(
        &self,
        _target: octarium_domain::session::subagents::SubagentInspectionTarget,
        _lines: usize,
    ) -> Result<octarium_domain::session::subagents::SubagentInspectionRequest, BackendError> {
        Err(BackendError::new(
            ErrorCode::Unsupported,
            "inspection request producer unavailable",
        ))
    }
    fn new_subagent_steering(
        &self,
        _target: octarium_domain::session::subagents::observation::ObservationTarget,
        _text: String,
    ) -> Result<
        octarium_domain::session::subagents::observation::ObservationSteerRequest,
        BackendError,
    > {
        Err(BackendError::new(
            ErrorCode::Unsupported,
            "steering request producer unavailable",
        ))
    }
    /// Resolve encoding through the immutable agent of the owning session.
    fn new_subagent_inspection_for(
        &self,
        _owner: &SessionKey,
        target: octarium_domain::session::subagents::SubagentInspectionTarget,
        lines: usize,
    ) -> Result<octarium_domain::session::subagents::SubagentInspectionRequest, BackendError> {
        self.new_subagent_inspection(target, lines)
    }
    fn new_subagent_steering_for(
        &self,
        _owner: &SessionKey,
        target: octarium_domain::session::subagents::observation::ObservationTarget,
        text: String,
    ) -> Result<
        octarium_domain::session::subagents::observation::ObservationSteerRequest,
        BackendError,
    > {
        self.new_subagent_steering(target, text)
    }
    /// Admit one command before observing it.
    ///
    /// `Err(Busy)` returned here is definite pre-admission backpressure: no
    /// operation was admitted, so a fresh call is safe after the transient
    /// contention clears. Once `Ok` returns a handle, retain it: a later
    /// terminal `Busy` belongs to that operation and must not be replayed as a
    /// new mutation.
    fn command(&self, command: Command) -> Result<RequestHandle<CommandResult>, BackendError>;
    /// Host-local admission for a connection's prepare/commit/cancel session close.
    /// This custody is not serialized or supplied by an untrusted client. Other
    /// commands must be rejected; ordinary mutations never acquire EOF cancellation.
    fn session_close_command(
        &self,
        _command: Command,
        _owner: SessionCloseOwner,
    ) -> Result<RequestHandle<CommandResult>, BackendError> {
        Err(BackendError::new(
            ErrorCode::Unsupported,
            "connection-owned session close unavailable",
        ))
    }
    /// Host-local custody of one authenticated grant's permission decision.
    /// Reject non-decision commands; never silently discard withdrawal custody.
    fn permission_decision_command(
        &self,
        _command: Command,
        _owner: PermissionDecisionOwner,
    ) -> Result<RequestHandle<CommandResult>, BackendError> {
        Err(BackendError::new(
            ErrorCode::Unsupported,
            "grant-owned permission decisions unavailable",
        ))
    }
    /// Register a controller-lifetime recovery consumer for this workspace.
    /// This call must not wait for remote IO. A backend may return a pending
    /// consumer whose commands report `Busy` until registration completes.
    fn queue_recovery_consumer(
        &self,
        _workspace: &WorkspaceKey,
    ) -> Result<QueueRecoveryConsumer, BackendError> {
        Err(BackendError::new(
            ErrorCode::Unsupported,
            "queue recovery consumer unavailable",
        ))
    }
    /// Host-local custody of an authenticated recovery consumer. Never serialize
    /// this owner or silently fall back to an unowned command.
    fn queue_recovery_command(
        &self,
        _command: Command,
        _owner: QueueRecoveryOwner,
    ) -> Result<RequestHandle<CommandResult>, BackendError> {
        Err(BackendError::new(
            ErrorCode::Unsupported,
            "owned queue recovery unavailable",
        ))
    }
    /// Admit a destructive queue control command with an optional preferred
    /// recovery owner captured from the submitting client.
    fn queue_control_command(
        &self,
        command: Command,
        _preferred_recovery: Option<QueueRecoveryOwner>,
    ) -> Result<RequestHandle<CommandResult>, BackendError> {
        self.command(command)
    }
    /// Admit one query before observing it. The pre-admission `Busy` contract
    /// is the same as [`Backend::command`].
    fn query(&self, query: Query) -> Result<RequestHandle<QueryResult>, BackendError>;

    /// Admit cursor-bearing history using trusted, process-local connection custody.
    fn history_page_query(
        &self,
        _query: Query,
        _owner: HistoryPageOwner,
    ) -> Result<RequestHandle<QueryResult>, BackendError> {
        Err(BackendError::new(
            ErrorCode::Unsupported,
            "owned history pages unavailable",
        ))
    }
    /// Local execution-owner feed for the daemon's authorized member inventory.
    /// This is not workspace acquisition, membership or command authority.
    fn resident_summaries(
        &self,
        _wake: Option<Wake>,
    ) -> Result<crate::observe::summary::ResidentSubscription, BackendError> {
        Err(BackendError::new(
            ErrorCode::Unsupported,
            "resident summaries unavailable",
        ))
    }
    /// Observe a single retained session without opening it or subscribing to its siblings.
    fn session_detail(
        &self,
        _session: &SessionKey,
        _membership_epoch: u64,
        _wake: Option<Wake>,
    ) -> Result<SessionDetailSubscription, BackendError> {
        Err(BackendError::new(
            ErrorCode::Unsupported,
            "session detail unavailable",
        ))
    }

    /// Validate and consume a display-only publication proof under the
    /// publication lock. The callback must be nonblocking and not reenter the
    /// backend. The daemon separately holds current lease and member authority.
    fn with_viewport_source(
        &self,
        _session: &SessionKey,
        _membership_epoch: u64,
        _source: &ViewportSource,
        _validated: &mut dyn FnMut(),
    ) -> Result<bool, BackendError> {
        Ok(false)
    }

    /// One revision barrier covers snapshot capture and listener registration.
    fn snapshot_subscribe(
        &self,
        resources: Vec<ResourceKey>,
        wake: Option<Wake>,
    ) -> Result<SnapshotSubscription, BackendError>;
    fn cancel(&self, request: &RequestId) -> Result<Cancellation, BackendError>;
}
