//! The production `Backend` implementation, event stream bridge, snapshot resync,
//! and typed error translation over a live `RemoteClient`.

use std::{
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    thread,
    time::Duration,
};

use octarium_api::{
    Backend, BackendError, BackendSnapshot, Cancellation, Capabilities, Command, CommandResult,
    ErrorCode, Query, QueryResult, RequestHandle, ServiceId, SnapshotSubscription, Wake,
    WorkspaceKey,
    events::{BackendEvent, EventWakes, SubscriptionSource},
    identity::{EventCursor, ResourceKey},
    requests::RequestSequence,
    snapshots::SessionSnapshot,
    terminal_agents::TerminalAgentSnapshot,
};
use octarium_domain::session::{
    permission::{PermissionConsumer, PermissionConsumerGuard},
    subagents::{
        SubagentInspectionRequest, SubagentInspectionTarget,
        observation::{ObservationInspectRequest, ObservationSteerRequest, ObservationTarget},
    },
};
use octarium_sync::PoisonExt;
use octarium_ui_core::ipc::{lease::LeaseScope, request::RequestError};
use octarium_ui_workspace::transport::{
    commands::{Commands, QueuedCommand},
    query_queue::Queries,
    recovery::Recoveries,
};
use octarium_wire::{
    catalog::WireBootstrap,
    ids::WireWorkspaceKey,
    lifecycle::{
        WireCancellation, WireSubscribeResult, WireSubscriptionEventBody, WireSubscriptionResource,
    },
};

use crate::ipc::remote::{
    Invalidation, InvalidationReason, RemoteClient, RemoteError, RemoteSubscription,
    SubscriptionFrame,
};

/// The remote `Backend` schedules commands by session and republishes daemon
/// events independently of command receipts through the local subscription source.
pub struct RemoteBackend {
    pub(super) service: ServiceId,
    capabilities: Capabilities,
    commands: Commands,
    queries: Queries,
    pub(super) bootstrap: WireBootstrap,
    events: Arc<SubscriptionSource<BackendEvent>>,
    pub(super) snapshot: Arc<Mutex<BackendSnapshot>>,
    stop: Arc<AtomicBool>,
    pub(super) observation_invalidation: Arc<Mutex<Option<Invalidation>>>,
    permissions: PermissionConsumer,
    wire_workspace: WireWorkspaceKey,
    permission_control: octarium_ui_workspace::transport::permissions::Permissions,
    recovery_control: Recoveries,
    next_typed_request: AtomicU64,
    client: Arc<RemoteClient>,
    pub(super) output_scope: Arc<LeaseScope>,
    // Serialize dequeue/commit with full refresh so replaced-stream frames
    // cannot overwrite the fresh snapshot. Wakes run after both locks release.
    subscription: Arc<tokio::sync::Mutex<Option<RemoteSubscription>>>,
    bridge: Mutex<Option<tokio::task::AbortHandle>>,
}

impl RemoteBackend {
    pub(super) fn start(
        client: Arc<RemoteClient>,
        service: ServiceId,
        key: WorkspaceKey,
        snapshot: BackendSnapshot,
        subscription: RemoteSubscription,
        bootstrap: &WireBootstrap,
    ) -> Result<Self, RemoteError> {
        if snapshot.cursor.service != service {
            return Err(RemoteError::Operation(BackendError::new(
                ErrorCode::StaleService,
                "initial workspace snapshot does not match the acquired service",
            )));
        }
        let capabilities = bootstrap.capabilities.api_capabilities();
        let capacity = capabilities.request_capacity;
        let sequence = RequestSequence::with_counter(service.clone(), client.request_counter());
        let commands = Commands::start(
            sequence.clone(),
            capacity,
            client.requests.clone(),
            key.clone(),
            request_failed,
        );
        let queries = Queries::start(
            sequence,
            capacity,
            client.requests.clone(),
            key.clone(),
            request_failed,
            crate::logging::history_query,
        );
        let workspace = WireWorkspaceKey::from(&key);
        let stop = Arc::new(AtomicBool::new(false));
        let permissions = PermissionConsumer::default();
        let permission_control = octarium_ui_workspace::transport::permissions::Permissions::start(
            client.requests.clone(),
            workspace.clone(),
            permissions.clone(),
            stop.clone(),
            request_failed,
        );
        let recovery_control =
            Recoveries::start(client.requests.clone(), key.clone(), request_failed);
        let snapshot = Arc::new(Mutex::new(snapshot));
        let events = Arc::new(SubscriptionSource::new(
            snapshot.lock_or_recover().cursor.clone(),
        ));
        let subscription = Arc::new(tokio::sync::Mutex::new(Some(subscription)));
        let observation_invalidation = Arc::new(Mutex::new(None));
        let output_scope = client.workspace_output_scope(&key);
        let bridge = crate::async_runtime::spawn({
            let client = client.clone();
            let workspace = workspace.clone();
            let workspace_key = key.clone();
            let service = service.clone();
            let events = events.clone();
            let snapshot = snapshot.clone();
            let subscription = subscription.clone();
            let stop = stop.clone();
            let observation_invalidation = observation_invalidation.clone();
            let output_scope = output_scope.clone();
            async move {
                event_loop_async(
                    client,
                    workspace,
                    workspace_key,
                    service,
                    events,
                    snapshot,
                    subscription,
                    stop,
                    observation_invalidation,
                    output_scope,
                )
                .await;
            }
        })
        .abort_handle();
        Ok(Self {
            service,
            capabilities,
            commands,
            queries,
            bootstrap: bootstrap.clone(),
            events,
            snapshot,
            stop,
            observation_invalidation,
            permissions,
            wire_workspace: workspace,
            permission_control,
            recovery_control,
            next_typed_request: AtomicU64::new(0),
            output_scope,
            client,
            subscription,
            bridge: Mutex::new(Some(bridge)),
        })
    }

    /// Stop the event bridge and wait for its subscription to unwind before a
    /// workspace retirement asks the daemon to stop the backing worker. The
    /// subscription drop performs the unsubscribe, so retiring first would
    /// leave the daemon waiting for an observer that this process still owns.
    pub(super) fn shutdown(&self) {
        self.output_scope.revoke("workspace observation stopped");
        self.stop.store(true, Ordering::Release);
        if let Some(bridge) = self.bridge.lock_or_recover().take() {
            bridge.abort();
        }
        // Drop the remote subscription synchronously before releasing the workspace
        // so unsubscribe executes ahead of any release/retire RPC.
        if let Ok(mut guard) = self.subscription.try_lock() {
            let _ = guard.take();
        }
        self.permissions.revoke();
        let _ = self.events.close();
    }

    pub(super) async fn shutdown_async(&self) {
        self.output_scope.revoke("workspace observation stopped");
        self.stop.store(true, Ordering::Release);
        if let Some(bridge) = self.bridge.lock_or_recover().take() {
            bridge.abort();
        }
        let _ = self.subscription.lock().await.take();
        self.permissions.revoke();
        let _ = self.events.close();
    }

    pub fn bootstrap(&self) -> &WireBootstrap {
        &self.bootstrap
    }

    /// Fetch and install a fresh workspace snapshot over the live connection.
    /// This only replaces read state; it never replays commands whose outcome
    /// is unknown.
    pub fn resnapshot(&self) -> Result<(), BackendError> {
        if let Some(failure) = self.observation_invalidation.lock_or_recover().as_ref() {
            return Err(BackendError::new(
                ErrorCode::StaleService,
                failure.detail.clone(),
            ));
        }
        let ok = crate::async_runtime::block_on(refresh_snapshot_async(
            &self.client,
            &self.wire_workspace,
            &self.events,
            &self.snapshot,
            &self.subscription,
        ));
        if ok {
            Ok(())
        } else {
            Err(BackendError::new(
                ErrorCode::Closed,
                "the live connection could not resnapshot; reconnect instead",
            ))
        }
    }

    fn typed_request_id(&self, kind: &str) -> String {
        let sequence = self.next_typed_request.fetch_add(1, Ordering::Relaxed) + 1;
        format!("octarium-client-{}-{kind}-{sequence}", std::process::id())
    }
}

impl Drop for RemoteBackend {
    fn drop(&mut self) {
        self.shutdown();
    }
}

impl Backend for RemoteBackend {
    fn identity(&self) -> ServiceId {
        self.service.clone()
    }

    fn capabilities(&self) -> Capabilities {
        self.capabilities.clone()
    }

    fn supports_strict_history_anchor(&self) -> bool {
        self.bootstrap.capabilities.features.iter().any(|feature| {
            feature == octarium_wire::conversation::FEATURE_HISTORY_PAGE_STRICT_ANCHOR
        })
    }

    fn permission_consumer(
        &self,
        workspace: &WorkspaceKey,
    ) -> Result<PermissionConsumerGuard, BackendError> {
        // Compatibility for explicit blocking callers. Foreground clients use
        // the retained, cancellable request below instead.
        let caller = thread::current();
        let mut request =
            self.request_permission_consumer(workspace, Some(Arc::new(move || caller.unpark())))?;
        loop {
            if let Some(guard) = request.try_take()? {
                return Ok(guard);
            }
            thread::park_timeout(Duration::from_millis(100));
        }
    }

    fn request_permission_consumer(
        &self,
        workspace: &WorkspaceKey,
        wake: Option<Wake>,
    ) -> Result<octarium_api::PermissionConsumerRequest, BackendError> {
        if WireWorkspaceKey::from(workspace) != self.wire_workspace {
            return Err(BackendError::new(
                ErrorCode::InvalidInput,
                "permission consumer belongs to another workspace",
            ));
        }
        if self.stop.load(Ordering::Acquire) {
            return Err(BackendError::new(
                ErrorCode::Closed,
                "the workspace observation is closed",
            ));
        }
        self.permission_control.request(wake)
    }

    fn new_subagent_inspection(
        &self,
        target: SubagentInspectionTarget,
        lines: usize,
    ) -> Result<SubagentInspectionRequest, BackendError> {
        if lines == 0 {
            return Err(BackendError::new(
                ErrorCode::InvalidInput,
                "an inspection must request at least one line",
            ));
        }
        match target {
            SubagentInspectionTarget::Observation(target) => Ok(
                SubagentInspectionRequest::Observation(ObservationInspectRequest {
                    request_id: self.typed_request_id("inspect"),
                    target,
                    limit: lines,
                }),
            ),
        }
    }

    fn new_subagent_steering(
        &self,
        target: ObservationTarget,
        text: String,
    ) -> Result<ObservationSteerRequest, BackendError> {
        if text.trim().is_empty() {
            return Err(BackendError::new(
                ErrorCode::InvalidInput,
                "steering text must not be blank",
            ));
        }
        Ok(ObservationSteerRequest {
            request_id: self.typed_request_id("steer"),
            target,
            message: text,
            receipt_only: false,
        })
    }

    fn queue_recovery_consumer(
        &self,
        workspace: &WorkspaceKey,
    ) -> Result<octarium_api::QueueRecoveryConsumer, BackendError> {
        let commands = self.commands.clone();
        self.recovery_control.acquire(
            workspace,
            move |command| commands.submit(command),
            self.stop.clone(),
        )
    }

    fn command(&self, command: Command) -> Result<RequestHandle<CommandResult>, BackendError> {
        if matches!(
            &command,
            Command::ClaimQueueRecovery { .. } | Command::AcknowledgeQueueRecovery { .. }
        ) {
            return Err(BackendError::new(
                ErrorCode::Denied,
                "queue recovery consumer is required",
            ));
        }
        let permission_grant = if matches!(&command, Command::DecidePermission { .. }) {
            Some(self.permission_control.current().ok_or_else(|| {
                BackendError::new(
                    ErrorCode::Denied,
                    "no permission responding epoch is active",
                )
            })?)
        } else {
            None
        };
        self.commands.submit(QueuedCommand {
            command,
            permission_grant,
            recovery_grant: None,
        })
    }

    fn query(&self, query: Query) -> Result<RequestHandle<QueryResult>, BackendError> {
        if matches!(
            &query,
            Query::SessionHistoryPage {
                strict_anchor: true,
                ..
            }
        ) && !self.supports_strict_history_anchor()
        {
            return Err(BackendError::new(
                ErrorCode::Unsupported,
                "daemon does not support strict history anchors",
            ));
        }
        self.queries.submit(query)
    }

    fn snapshot_subscribe(
        &self,
        resources: Vec<ResourceKey>,
        wake: Option<Wake>,
    ) -> Result<SnapshotSubscription, BackendError> {
        // The daemon subscription is opened for the whole workspace. A
        // session-scoped observer is filtered before this local queue so
        // unrelated churn cannot exhaust it; a workspace/backend scope sees
        // the complete workspace superset.
        let workspace_scoped = resources.is_empty()
            || resources.iter().any(|resource| {
                matches!(
                    resource,
                    ResourceKey::Workspace(_) | ResourceKey::Backend(_)
                )
            });
        let sessions: Vec<_> = resources
            .iter()
            .filter_map(|resource| match resource {
                ResourceKey::Session(key) => Some(key.clone()),
                _ => None,
            })
            .collect();
        let capacity = self
            .capabilities
            .subscription_capacity
            .max(std::num::NonZeroUsize::MIN);
        // Snapshot capture and listener registration share the publication
        // barrier. Only in-memory commits hold this lock: resubscribe RPCs
        // and observer wakes run outside it, preserving local bootstrap.
        let snapshot = self.snapshot.lock().map_err(|_| {
            BackendError::new(ErrorCode::WorkerFailed, "the snapshot mutex is poisoned")
        })?;
        let subscription = self.events.subscribe(capacity, wake)?;
        if !workspace_scoped && !sessions.is_empty() {
            let wanted = sessions;
            subscription.set_filter(move |event| match event {
                BackendEvent::SessionChanged(snapshot) => wanted.contains(&snapshot.key),
                BackendEvent::SessionReleased(lease) => wanted.contains(&lease.session),
                BackendEvent::SessionRemoved(session) => wanted.contains(session),
                BackendEvent::Diagnostic { .. } => true,
                _ => false,
            });
        }
        Ok(SnapshotSubscription {
            snapshot: snapshot.clone(),
            subscription,
        })
    }

    fn cancel(&self, id: &octarium_api::RequestId) -> Result<Cancellation, BackendError> {
        self.service.validate_request(id)?;
        let reply = self
            .client
            .requests
            .cancel(id.sequence)
            .map_err(|error| remote_failed(error.into()))?;
        Ok(match reply.cancellation {
            WireCancellation::CancelledBeforeExecution => Cancellation::CancelledBeforeExecution,
            WireCancellation::TooLate => Cancellation::TooLate,
            WireCancellation::OutcomeUncertain => Cancellation::OutcomeUncertain,
            WireCancellation::AlreadyCompleted => Cancellation::AlreadyCompleted,
        })
    }
}

pub(super) fn request_failed(error: RequestError) -> BackendError {
    remote_failed(error.into())
}

/// Apply one daemon event to the cached snapshot and turn it into the neutral
/// event consumers already understand. `None` means only a fresh snapshot can
/// express the change.
pub(super) fn apply_event(
    snapshot: &mut BackendSnapshot,
    event: WireSubscriptionEventBody,
) -> Result<Option<BackendEvent>, BackendError> {
    match event {
        WireSubscriptionEventBody::MemberObservation { .. }
        | WireSubscriptionEventBody::GitOverviewObservation { .. }
        | WireSubscriptionEventBody::SessionDetailObservation { .. } => Err(BackendError::new(
            ErrorCode::InvalidInput,
            "typed observation on a workspace subscription",
        )),
        WireSubscriptionEventBody::SessionMetadataChanged { .. } => Err(BackendError::new(
            ErrorCode::InvalidInput,
            "metadata cannot replace canonical session state",
        )),
        WireSubscriptionEventBody::RegistryChanged { registry } => {
            let registry = registry.to_api().map_err(|error| error.to_api())?;
            snapshot.registry = registry.clone();
            Ok(Some(BackendEvent::RegistryChanged(registry)))
        }
        WireSubscriptionEventBody::TerminalAgentsChanged { agents } => {
            let agents = agents
                .iter()
                .map(|agent| agent.to_api().map(Arc::new).map_err(|error| error.to_api()))
                .collect::<Result<Vec<Arc<TerminalAgentSnapshot>>, BackendError>>()?;
            snapshot.terminal_agents = agents.clone();
            Ok(Some(BackendEvent::TerminalAgentsChanged(agents)))
        }
        WireSubscriptionEventBody::QueueRecoveriesChanged => Ok(None),
        WireSubscriptionEventBody::FileDirectoryChanged { .. }
        | WireSubscriptionEventBody::FileDirectoryPatched { .. } => Err(BackendError::new(
            ErrorCode::InvalidInput,
            "Files event on a backend subscription",
        )),
        WireSubscriptionEventBody::WorkspaceReleased {
            workspace: released,
        } => {
            let released = released.to_api().map_err(|error| error.to_api())?;
            snapshot
                .sessions
                .retain(|session| session.key.workspace != released);
            Ok(Some(BackendEvent::WorkspaceReleased(released)))
        }
        WireSubscriptionEventBody::SessionChanged { session } => {
            let session = SessionSnapshot::try_from(*session).map_err(|error| error.to_api())?;
            match snapshot
                .sessions
                .iter_mut()
                .find(|current| current.key == session.key)
            {
                Some(current) => *current = Arc::new(session.clone()),
                None => snapshot.sessions.push(Arc::new(session.clone())),
            }
            Ok(Some(BackendEvent::SessionChanged(Arc::new(session))))
        }
        WireSubscriptionEventBody::SessionUpdated { update } => {
            if update.base_revision != snapshot.cursor.revision {
                return Ok(None);
            }
            let key = update.key.to_api().map_err(|error| error.to_api())?;
            let Some(current) = snapshot.sessions.iter_mut().find(|row| row.key == key) else {
                return Ok(None);
            };
            let next = Arc::new(update.apply(current).map_err(|error| error.to_api())?);
            *current = next.clone();
            Ok(Some(BackendEvent::SessionChanged(next)))
        }
        WireSubscriptionEventBody::SessionRemoved { session } => {
            let session = session.to_api().map_err(|error| error.to_api())?;
            snapshot.sessions.retain(|row| row.key != session);
            Ok(Some(BackendEvent::SessionRemoved(session)))
        }
        WireSubscriptionEventBody::SessionReleased { lease } => {
            let lease = lease.to_api().map_err(|error| error.to_api())?;
            snapshot
                .sessions
                .retain(|session| session.key != lease.session);
            Ok(Some(BackendEvent::SessionReleased(lease)))
        }
        WireSubscriptionEventBody::Diagnostic { resource, error } => {
            Ok(Some(BackendEvent::Diagnostic {
                resource: resource.to_api().map_err(|error| error.to_api())?,
                error: error.to_api(),
            }))
        }
    }
}

struct EventBridgeWake(Arc<tokio::sync::Notify>);

impl std::task::Wake for EventBridgeWake {
    fn wake(self: Arc<Self>) {
        self.0.notify_one();
    }

    fn wake_by_ref(self: &Arc<Self>) {
        self.0.notify_one();
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) async fn event_loop_async(
    client: Arc<RemoteClient>,
    workspace: WireWorkspaceKey,
    workspace_key: WorkspaceKey,
    service: ServiceId,
    events: Arc<SubscriptionSource<BackendEvent>>,
    snapshot: Arc<Mutex<BackendSnapshot>>,
    subscription: Arc<tokio::sync::Mutex<Option<RemoteSubscription>>>,
    stop: Arc<AtomicBool>,
    observation_invalidation: Arc<Mutex<Option<Invalidation>>>,
    output_scope: Arc<LeaseScope>,
) {
    let notify = Arc::new(tokio::sync::Notify::new());
    let waker = std::task::Waker::from(Arc::new(EventBridgeWake(notify.clone())));
    loop {
        if stop.load(Ordering::Acquire) {
            return;
        }
        enum Dequeue {
            Closed(String),
            Resync(u64),
            NeedRefresh(u64),
            Empty,
        }
        let action = {
            let sub = subscription.lock().await;
            if let Some(s) = sub.as_ref() {
                s.register_waker(&waker);
            }
            match sub.as_ref().and_then(RemoteSubscription::try_next) {
                None => Dequeue::Empty,
                Some(SubscriptionFrame::Event(event)) => {
                    let cursor = EventCursor {
                        service: service.clone(),
                        revision: event.revision,
                    };
                    let minimum_revision = cursor.revision;
                    let mut snap = snapshot.lock_or_recover();
                    // Two fences, two different invariants. This loop owns delivery
                    // order: nothing at or below the delivered cursor is replayed,
                    // and a session patch must match both ends of its interval
                    // (including a stream delta's own sequence). `apply_event` owns
                    // the patch-to-baseline rule, because `apply` itself validates
                    // only the session identity; it is also the unit-test seam.
                    if cursor.revision <= snap.cursor.revision {
                        continue;
                    }
                    let mismatched = matches!(&event.event, WireSubscriptionEventBody::SessionUpdated { update }
                        if !update.matches_delivery(snap.cursor.revision, cursor.revision));
                    let merged = if mismatched {
                        Ok(None)
                    } else {
                        apply_event(&mut snap, event.event)
                    };
                    match merged {
                        Ok(Some(event)) => {
                            snap.cursor = cursor.clone();
                            drop(snap);
                            drop(sub);
                            let notifications = events.publish_deferred(cursor, event);
                            if let Err(error) = &notifications {
                                invalidate_observation(&observation_invalidation, error);
                                output_scope.revoke("workspace observation publication failed");
                            }
                            if !publish_observation(
                                notifications,
                                &events,
                                &observation_invalidation,
                            ) {
                                return;
                            }
                            continue;
                        }
                        Ok(None) | Err(_) => Dequeue::NeedRefresh(minimum_revision),
                    }
                }
                Some(SubscriptionFrame::Resync(resync)) => Dequeue::Resync(resync.revision),
                Some(SubscriptionFrame::Closed(reason)) => Dequeue::Closed(reason),
            }
        };
        let (notifications, closed) = match action {
            Dequeue::Empty => {
                tokio::select! {
                    _ = notify.notified() => {}
                    _ = tokio::time::sleep(Duration::from_millis(50)) => {}
                }
                continue;
            }
            Dequeue::NeedRefresh(min_rev) | Dequeue::Resync(min_rev) => {
                const BACKOFF_MS: [u64; 3] = [200, 500, 1000];
                let mut refreshed = None;
                for attempt in 0..=BACKOFF_MS.len() {
                    if stop.load(Ordering::Acquire) || client.closed_reason().is_some() {
                        break;
                    }
                    let mut sub = subscription.lock().await;
                    let result = refresh_snapshot_locked_async(
                        &client, &workspace, &events, &snapshot, &mut sub, min_rev,
                    )
                    .await;
                    drop(sub);
                    let retryable = matches!(
                        &result,
                        Err(error)
                            if matches!(
                                error.code,
                                ErrorCode::Busy
                                    | ErrorCode::Backpressure
                                    | ErrorCode::QueueFull
                                    | ErrorCode::DeadlineExceeded
                            )
                    );
                    refreshed = Some(result);
                    if !retryable {
                        break;
                    }
                    let Some(delay_ms) = BACKOFF_MS.get(attempt).copied() else {
                        break;
                    };
                    if stop.load(Ordering::Acquire) || client.closed_reason().is_some() {
                        break;
                    }
                    tokio::time::sleep(Duration::from_millis(delay_ms)).await;
                }
                let Some(refreshed) = refreshed else {
                    continue;
                };
                (refreshed, false)
            }
            Dequeue::Closed(reason) => {
                if let Some(failure) = client.invalidation() {
                    observation_invalidation
                        .lock_or_recover()
                        .get_or_insert(failure);
                } else {
                    invalidate_observation(
                        &observation_invalidation,
                        &BackendError::new(ErrorCode::Closed, &reason),
                    );
                }
                let cursor = snapshot.lock_or_recover().cursor.clone();
                let diagnostic = BackendEvent::Diagnostic {
                    resource: ResourceKey::Workspace(workspace_key.clone()),
                    error: BackendError::new(ErrorCode::Closed, reason),
                };
                (events.publish_deferred(cursor, diagnostic), true)
            }
        };
        if let Err(error) = &notifications {
            invalidate_observation(&observation_invalidation, error);
            output_scope.revoke("workspace observation publication failed");
        } else if closed {
            output_scope.revoke("workspace observation closed");
        }
        if !publish_observation(notifications, &events, &observation_invalidation) {
            return;
        }
        if closed {
            let _ = events.close();
            return;
        }
    }
}

pub(super) fn publish_observation(
    result: Result<EventWakes, BackendError>,
    events: &SubscriptionSource<BackendEvent>,
    invalidation: &Mutex<Option<Invalidation>>,
) -> bool {
    match result {
        Ok(notifications) => {
            notifications.notify();
            true
        }
        Err(error) => {
            invalidate_observation(invalidation, &error);
            let _ = events.close();
            false
        }
    }
}

fn invalidate_observation(invalidation: &Mutex<Option<Invalidation>>, error: &BackendError) {
    // Publish the workspace-local failure BEFORE waking subscribers. Keep the
    // transport and original request outcomes alive; replacement acquires the
    // exact workspace without replaying any business mutation.
    invalidation
        .lock_or_recover()
        .get_or_insert_with(|| Invalidation {
            reason: InvalidationReason::ObservationFailed,
            error_code: Some(error.code),
            detail: format!("workspace observation failed: {error}"),
        });
}

/// Replace both the cached snapshot and the remote subscription after a lag or
/// a change that only a full snapshot expresses. The synchronous RPC runs only
/// on the caller/bridge worker, outside the snapshot publication lock.
async fn refresh_snapshot_async(
    client: &Arc<RemoteClient>,
    workspace: &WireWorkspaceKey,
    events: &SubscriptionSource<BackendEvent>,
    snapshot: &Mutex<BackendSnapshot>,
    subscription: &tokio::sync::Mutex<Option<RemoteSubscription>>,
) -> bool {
    let notifications = {
        let mut subscription = subscription.lock().await;
        refresh_snapshot_locked_async(client, workspace, events, snapshot, &mut subscription, 0)
            .await
    };
    match notifications {
        Ok(notifications) => {
            notifications.notify();
            true
        }
        Err(_) => false,
    }
}

/// The subscription lock is the revision barrier, including the subscribe RPC:
/// neither an old frame nor another refresh can commit while it is in flight.
async fn refresh_snapshot_locked_async(
    client: &Arc<RemoteClient>,
    workspace: &WireWorkspaceKey,
    events: &SubscriptionSource<BackendEvent>,
    snapshot: &Mutex<BackendSnapshot>,
    subscription: &mut Option<RemoteSubscription>,
    minimum_revision: u64,
) -> Result<EventWakes, BackendError> {
    let (reply, fresh_subscription) = match client
        .subscribe_workspace_control_async(workspace, all_subscription_resources(workspace))
        .await
    {
        Err(RemoteError::Operation(error)) if error.code == ErrorCode::Backpressure => {
            // At the subscription cap the old observer occupies the slot the
            // replacement needs. Retire it under the same publication barrier
            // and wait for the daemon's acknowledgement before retrying once.
            let Some(mut old) = subscription.take() else {
                return Err(error);
            };
            old.unsubscribe_async().await.map_err(remote_failed)?;
            client
                .subscribe_workspace_control_async(workspace, all_subscription_resources(workspace))
                .await
                .map_err(remote_failed)?
        }
        result => result.map_err(remote_failed)?,
    };
    let fresh = match reply.result {
        WireSubscribeResult::MetadataSnapshot { .. } => {
            return Err(BackendError::new(
                ErrorCode::InvalidInput,
                "metadata cannot replace a full workspace snapshot",
            ));
        }
        WireSubscribeResult::Snapshot { snapshot } => {
            snapshot.to_api().map_err(|error| error.to_api())?
        }
        WireSubscribeResult::Failed { error } => return Err(error.to_api()),
    };
    let mut snapshot = snapshot.lock_or_recover();
    validate_fresh_snapshot(&snapshot, &fresh, minimum_revision)?;
    let cursor = fresh.cursor.clone();
    *snapshot = fresh;
    *subscription = Some(fresh_subscription);
    events.require_resync_deferred(cursor)
}

pub(super) fn validate_fresh_snapshot(
    before: &BackendSnapshot,
    fresh: &BackendSnapshot,
    minimum_revision: u64,
) -> Result<(), BackendError> {
    if fresh.cursor.service != before.cursor.service
        || fresh.cursor.revision < before.cursor.revision.max(minimum_revision)
    {
        return Err(BackendError::new(
            ErrorCode::Closed,
            "resubscription changed service identity or rewound its cursor",
        ));
    }
    Ok(())
}

/// The adapter publishes every resource through one revisioned subscription;
/// the local Backend also ignores the per-observer `resources` filter, so a
/// superset here preserves equivalence without hiding registry or queue
/// changes behind an observer that asked only for sessions.
pub(super) fn all_subscription_resources(
    workspace: &WireWorkspaceKey,
) -> Vec<WireSubscriptionResource> {
    vec![
        WireSubscriptionResource::Registry,
        WireSubscriptionResource::TerminalAgents,
        WireSubscriptionResource::QueueRecoveries,
        WireSubscriptionResource::Workspace(workspace.clone()),
    ]
}

pub(crate) fn map_request_error(error: RequestError) -> BackendError {
    remote_failed(error.into())
}

pub(crate) fn remote_failed(error: RemoteError) -> BackendError {
    match error {
        RemoteError::Operation(error) => error,
        RemoteError::Closed(reason) => BackendError::new(ErrorCode::Closed, reason),
        RemoteError::PendingFull { limit } => BackendError::new(
            ErrorCode::Backpressure,
            format!("the client already holds {limit} pending requests"),
        ),
        RemoteError::Oversized { limit } => BackendError::new(
            ErrorCode::Oversized,
            format!("the request exceeds the {limit}-byte daemon transport limit"),
        ),
        RemoteError::Unsupported(detail) => BackendError::new(ErrorCode::Unsupported, detail),
        RemoteError::ComposeTimeout { workspace, seconds } => BackendError::new(
            ErrorCode::DeadlineExceeded,
            format!("workspace {workspace} did not compose within {seconds}s"),
        ),
        RemoteError::Protocol(error) => BackendError::new(
            ErrorCode::SynchronizationFailed,
            format!("the daemon frame could not be decoded: {error}"),
        ),
        RemoteError::Handshake(error) => BackendError::new(
            ErrorCode::SynchronizationFailed,
            format!("the daemon handshake failed: {error}"),
        ),
        RemoteError::Startup(detail) => BackendError::new(ErrorCode::NotRunning, detail),
        RemoteError::Management(error) => {
            use crate::management::FailureKind;
            let code = match error.kind() {
                FailureKind::Unavailable | FailureKind::Startup => ErrorCode::NotRunning,
                FailureKind::Denied => ErrorCode::Denied,
                FailureKind::WrongBackend => ErrorCode::WrongBackend,
                FailureKind::Incompatible | FailureKind::Unsupported => ErrorCode::Unsupported,
                FailureKind::InvalidState => ErrorCode::InvalidInput,
                _ => ErrorCode::SynchronizationFailed,
            };
            BackendError::new(code, error.to_string())
        }
        RemoteError::Unauthorized(detail) => BackendError::new(ErrorCode::Denied, detail),
        RemoteError::Transport(error) => {
            BackendError::new(ErrorCode::UnknownOutcome, error.to_string())
        }
        RemoteError::Timeout => BackendError::new(
            ErrorCode::UnknownOutcome,
            "the daemon did not answer before the request deadline",
        ),
        RemoteError::Decode(error) => BackendError::new(
            ErrorCode::UnknownOutcome,
            format!("the daemon result could not be decoded: {error}"),
        ),
    }
}
