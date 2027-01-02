//! Correlated request/response exchange over one split transport.
//!
//! Reads run on a dedicated thread so results for concurrent operations arrive
//! even while another caller is waiting; every request is keyed by its protocol
//! id and only the matching result releases the waiter.
#[cfg(test)]
use std::time::Instant;
use std::{
    any::{Any, TypeId},
    collections::HashMap,
    fmt::{Display, Formatter},
    path::Path,
    sync::{
        Arc, Mutex,
        atomic::{AtomicU8, Ordering},
    },
    thread,
    time::Duration,
};

use morino_api::{BackendError, ErrorCode, ServiceId, WorkspaceKey, requests::RequestCounter};
use morino_domain::workspace::ClientFormFactor;
use morino_protocol::{CodecError, Hello, RequestId, ServerIdentity};
#[cfg(test)]
use morino_transport::Transport;
use morino_transport::{
    DuplexTransport, FrameLane, HandshakeError, OutputConnector, Session, TransportError,
};
use morino_ui_core::{
    ipc::{
        LaneHandshakeError,
        bootstrap::{ConnectError, ConnectedLane},
        control_lane::ControlLane,
        inbound::ReaderStartError,
        lease::{LeaseScope, LeaseScopes},
        outbound::{Outbound, WriteError},
        request::{Receipt, RequestError, Requests},
    },
    runtime::scope::SharedResourceInit,
};
use morino_ui_workspace::workspace::{Members, SubscribeError, subscribe_workspace};
use morino_wire::{
    catalog::{WireBootstrap, WireRegistrySnapshot, WireWorkspaceDefinition},
    error::WireBackendError,
    ids::WireWorkspaceKey,
    lifecycle::{WireSubscribeReply, WireSubscriptionMode, WireSubscriptionResource},
    registry::WireCapturedRegistryAuthority,
};
use serde_json::Value;

use crate::{ipc::surface::SurfaceStream, management::ManagementError};

mod subscription;
#[cfg(all(any(test, feature = "service-tests"), unix))]
use morino_ui_core::ipc::subscription::LocalSubscription;
pub use morino_ui_core::ipc::{
    inbound::{Invalidation, InvalidationReason, MAX_SUBSCRIPTION_EVENTS, SubscriptionFrame},
    outbound::{LinkHealth, LinkHealthSnapshot},
    request::CALL_TIMEOUT,
};
pub use subscription::RemoteSubscription;

#[cfg(test)]
mod tests;

/// Why a remote client could not complete an exchange.
#[derive(Debug)]
pub enum RemoteError {
    Transport(TransportError),
    Protocol(CodecError),
    Handshake(HandshakeError),
    Operation(BackendError),
    Decode(serde_json::Error),
    Timeout,
    ComposeTimeout { workspace: String, seconds: u64 },
    Startup(String),
    Management(ManagementError),
    Unauthorized(String),
    PendingFull { limit: usize },
    Oversized { limit: u64 },
    Unsupported(String),
    Closed(String),
}

impl Display for RemoteError {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Transport(error) => write!(formatter, "the daemon lane failed: {error}"),
            Self::Protocol(error) => write!(formatter, "the daemon frame was refused: {error}"),
            Self::Handshake(error) => write!(formatter, "the daemon handshake failed: {error}"),
            Self::Operation(error) => {
                write!(formatter, "the daemon refused the operation: {error}")
            }
            Self::Decode(error) => {
                write!(formatter, "the daemon answer could not be read: {error}")
            }
            Self::Timeout => {
                formatter.write_str("the daemon did not answer before the client deadline")
            }
            Self::ComposeTimeout { workspace, seconds } => write!(
                formatter,
                "workspace {workspace} did not compose within {seconds}s"
            ),
            Self::Startup(detail) => {
                write!(formatter, "starting the local daemon failed: {detail}")
            }
            Self::Management(error) => error.fmt(formatter),
            Self::Unauthorized(detail) => formatter.write_str(detail),
            Self::PendingFull { limit } => write!(
                formatter,
                "the client already waits for {limit} daemon answers; finish or drop one first"
            ),
            Self::Oversized { limit } => write!(
                formatter,
                "the request is larger than the {limit}-byte chunked-operation limit"
            ),
            Self::Unsupported(detail) => formatter.write_str(detail),
            Self::Closed(detail) => formatter.write_str(detail),
        }
    }
}

impl std::error::Error for RemoteError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Transport(error) => Some(error),
            Self::Protocol(error) => Some(error),
            Self::Handshake(error) => Some(error),
            Self::Operation(error) => Some(error),
            Self::Decode(error) => Some(error),
            Self::Management(error) => Some(error),
            Self::Timeout
            | Self::ComposeTimeout { .. }
            | Self::Startup(_)
            | Self::Unauthorized(_)
            | Self::PendingFull { .. }
            | Self::Oversized { .. }
            | Self::Unsupported(_)
            | Self::Closed(_) => None,
        }
    }
}

impl From<TransportError> for RemoteError {
    fn from(error: TransportError) -> Self {
        Self::Transport(error)
    }
}
impl From<CodecError> for RemoteError {
    fn from(error: CodecError) -> Self {
        Self::Protocol(error)
    }
}
impl From<HandshakeError> for RemoteError {
    fn from(error: HandshakeError) -> Self {
        Self::Handshake(error)
    }
}
impl From<serde_json::Error> for RemoteError {
    fn from(error: serde_json::Error) -> Self {
        Self::Decode(error)
    }
}
impl From<WireBackendError> for RemoteError {
    fn from(error: WireBackendError) -> Self {
        Self::Operation(error.to_api())
    }
}

#[must_use]
pub(crate) struct RemoteReceipt(Receipt);

impl RemoteReceipt {
    pub(crate) fn wait<T: serde::de::DeserializeOwned>(
        self,
        client: &RemoteClient,
    ) -> Result<T, RemoteError> {
        self.0.wait(&client.requests).map_err(RemoteError::from)
    }
}

/// Negotiated optional P2 sync-resilience capabilities for one connection.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(crate) struct SyncCapabilities {
    pub client_presence: bool,
    pub live_baseline: bool,
    pub client_intent_id: bool,
}

impl SyncCapabilities {
    fn from_bootstrap(bootstrap: &WireBootstrap) -> Self {
        let features = &bootstrap.capabilities.features;
        Self {
            client_presence: features
                .iter()
                .any(|f| f == morino_wire::lifecycle::FEATURE_CLIENT_PRESENCE),
            live_baseline: features
                .iter()
                .any(|f| f == morino_wire::observe::FEATURE_LIVE_BASELINE),
            client_intent_id: features
                .iter()
                .any(|f| f == morino_wire::lifecycle::FEATURE_CROSS_CONNECTION_INTENT),
        }
    }
}

const PRESENCE_ACTIVE: u8 = 0;
const PRESENCE_BACKGROUND: u8 = 1;
const PRESENCE_PARKED: u8 = 2;
const PRESENCE_UNSET: u8 = u8::MAX;

fn encode_presence(presence: morino_ui_core::runtime::activity::ClientPresence) -> u8 {
    use morino_ui_core::runtime::activity::ClientPresence;
    match presence {
        ClientPresence::Active => PRESENCE_ACTIVE,
        ClientPresence::Background => PRESENCE_BACKGROUND,
        ClientPresence::Parked => PRESENCE_PARKED,
    }
}

fn to_wire_presence(
    presence: morino_ui_core::runtime::activity::ClientPresence,
) -> morino_wire::lifecycle::WireClientPresence {
    use morino_ui_core::runtime::activity::ClientPresence;
    use morino_wire::lifecycle::WireClientPresence;
    match presence {
        ClientPresence::Active => WireClientPresence::Active,
        ClientPresence::Background => WireClientPresence::Background,
        ClientPresence::Parked => WireClientPresence::Parked,
    }
}

/// One live connection to a daemon, shared by every remote backend it serves.
pub struct RemoteClient {
    outbound: Arc<Outbound>,
    output_scopes: Arc<LeaseScopes>,
    output_connector: Option<Arc<dyn OutputConnector>>,
    shared_resources: Mutex<HashMap<TypeId, Arc<dyn Any + Send + Sync>>>,
    session: Session,
    pub(super) requests: Arc<Requests>,
    control_lane: Arc<ControlLane>,
    sync_caps: SyncCapabilities,
    reported_presence: AtomicU8,
}

impl RemoteClient {
    /// Complete the handshake, start the reader and fetch the served catalog.
    pub fn connect(
        transport: impl DuplexTransport,
        hello: &Hello,
    ) -> Result<(Arc<Self>, WireBootstrap), RemoteError> {
        Self::connect_with_output(transport, hello, None)
    }

    pub fn connect_with_output(
        transport: impl DuplexTransport,
        hello: &Hello,
        output_connector: Option<Arc<dyn OutputConnector>>,
    ) -> Result<(Arc<Self>, WireBootstrap), RemoteError> {
        Self::connect_lane(
            transport.into_lane(Duration::from_secs(2))?,
            hello,
            output_connector,
        )
    }

    /// Run the application protocol over native, independently owned I/O.
    /// No socket cloning or transport-specific addressing is required here.
    pub fn connect_lane(
        lane: FrameLane,
        hello: &Hello,
        output_connector: Option<Arc<dyn OutputConnector>>,
    ) -> Result<(Arc<Self>, WireBootstrap), RemoteError> {
        Self::connect_lane_at(lane, hello, output_connector, None)
    }

    pub(super) fn connect_lane_at(
        lane: FrameLane,
        hello: &Hello,
        output_connector: Option<Arc<dyn OutputConnector>>,
        expected: Option<&ServiceId>,
    ) -> Result<(Arc<Self>, WireBootstrap), RemoteError> {
        let output_scopes = Arc::new(LeaseScopes::default());
        let scopes = output_scopes.clone();
        let (lane, bootstrap) = ConnectedLane::connect(
            lane,
            hello,
            expected,
            move |reason| scopes.revoke_all_deferred(reason),
            |server, snapshot| {
                crate::logging::heartbeat_degraded(
                    server,
                    snapshot.health,
                    snapshot.consecutive_misses,
                );
            },
        )
        .map_err(RemoteError::from)?;
        let sync_caps = SyncCapabilities::from_bootstrap(&bootstrap);
        let client = Arc::new(Self {
            outbound: lane.outbound,
            output_scopes,
            output_connector,
            shared_resources: Mutex::new(HashMap::new()),
            session: lane.session,
            requests: lane.requests,
            control_lane: lane.control_lane,
            sync_caps,
            reported_presence: AtomicU8::new(PRESENCE_UNSET),
        });
        Ok((client, bootstrap))
    }

    #[allow(dead_code)]
    pub(crate) fn sync_capabilities(&self) -> SyncCapabilities {
        self.sync_caps
    }

    /// Report connection presence to the daemon without blocking the worker loop
    /// for `Active`/`Background` updates. `Parked` sends with a short bounded
    /// budget before socket teardown. No-op when the daemon does not advertise
    /// `sync.client_presence.v1`.
    pub(crate) fn set_presence(
        &self,
        presence: morino_ui_core::runtime::activity::ClientPresence,
    ) {
        if !self.sync_caps.client_presence || self.closed_reason().is_some() {
            return;
        }
        let encoded = encode_presence(presence);
        let prev = self.reported_presence.swap(encoded, Ordering::AcqRel);
        if prev == encoded {
            return;
        }
        // Avoid sending an initial redundant `Active` RPC on every fresh connection.
        if prev == PRESENCE_UNSET && encoded == PRESENCE_ACTIVE {
            return;
        }
        let wire = to_wire_presence(presence);
        let requests = Arc::clone(&self.requests);
        if matches!(
            presence,
            morino_ui_core::runtime::activity::ClientPresence::Parked
        ) {
            let (done_tx, done_rx) = std::sync::mpsc::sync_channel(1);
            crate::async_runtime::spawn(async move {
                let _ = tokio::time::timeout(
                    Duration::from_millis(250),
                    requests.report_client_presence_async(wire),
                )
                .await;
                let _ = done_tx.send(());
            });
            let _ = done_rx.recv_timeout(Duration::from_millis(250));
            return;
        }
        crate::async_runtime::spawn(async move {
            let _ = tokio::time::timeout(
                Duration::from_secs(2),
                requests.report_client_presence_async(wire),
            )
            .await;
        });
    }

    pub fn session(&self) -> &Session {
        &self.session
    }

    pub fn server(&self) -> &ServerIdentity {
        &self.session.server
    }

    /// Highest payload schema both peers can decode.
    pub fn schema(&self) -> u32 {
        self.session.wire_schema
    }

    /// Send one operation and return its completed body.
    pub fn call<T: serde::de::DeserializeOwned>(
        &self,
        operation: &str,
        arguments: Value,
    ) -> Result<T, RemoteError> {
        self.requests
            .call(operation, arguments)
            .map_err(RemoteError::from)
    }

    /// Send one operation using the caller's sequence. The `Backend` adapter
    /// passes its request-id sequence so `cancel` and retained outcomes address
    /// exactly the operation the observer holds.
    pub fn call_at<T: serde::de::DeserializeOwned>(
        &self,
        sequence: u64,
        operation: &str,
        arguments: Value,
    ) -> Result<T, RemoteError> {
        self.start_call_at(sequence, operation, arguments, None)?
            .wait(self)
    }

    /// Send one operation and await its completed body without blocking the caller's thread.
    pub(crate) async fn call_async<T: serde::de::DeserializeOwned>(
        &self,
        operation: &str,
        arguments: Value,
    ) -> Result<T, RemoteError> {
        self.requests
            .call_async(operation, arguments)
            .await
            .map_err(RemoteError::from)
    }

    /// Send one operation and return its completed body without interpreting it.
    pub fn call_value(&self, operation: &str, arguments: Value) -> Result<Value, RemoteError> {
        let id = self.reserve_request()?;
        self.call_at(id.sequence, operation, arguments)
    }

    pub fn reserve_request(&self) -> Result<RequestId, RemoteError> {
        self.requests.reserve_request().map_err(RemoteError::from)
    }

    pub(crate) fn request_counter(&self) -> RequestCounter {
        self.requests.request_counter()
    }

    pub(crate) fn start_call_at(
        &self,
        sequence: u64,
        operation: &str,
        arguments: Value,
        notify: Option<thread::Thread>,
    ) -> Result<RemoteReceipt, RemoteError> {
        self.requests
            .start_call_at(sequence, operation, arguments, notify)
            .map(RemoteReceipt)
            .map_err(RemoteError::from)
    }

    pub(super) fn registry_authority(&self) -> Result<WireCapturedRegistryAuthority, RemoteError> {
        morino_ui_workspace::registry::authority(&self.requests).map_err(RemoteError::from)
    }

    pub(super) fn registry(&self) -> Result<WireRegistrySnapshot, RemoteError> {
        morino_ui_workspace::registry::snapshot(&self.requests).map_err(RemoteError::from)
    }

    pub(super) async fn registry_async(&self) -> Result<WireRegistrySnapshot, RemoteError> {
        morino_ui_workspace::registry::snapshot_async(&self.requests)
            .await
            .map_err(RemoteError::from)
    }

    /// Resolve a registered project root to its workspace identity.
    pub fn resolve_workspace(&self, root: &Path) -> Result<WireWorkspaceDefinition, RemoteError> {
        morino_ui_workspace::workspace::resolve(&self.requests, root).map_err(RemoteError::from)
    }

    /// Retain a workspace slot on this lane and enable its output scope.
    pub(crate) async fn acquire_workspace_async<F: std::future::Future<Output = ()>>(
        &self,
        workspace: &WireWorkspaceKey,
        sleep: impl FnMut(Duration) -> F,
    ) -> Result<ServiceId, RemoteError> {
        self.acquire_workspace_tracked(workspace, sleep, &mut false)
            .await
    }

    pub(crate) async fn acquire_workspace_tracked<F: std::future::Future<Output = ()>>(
        &self,
        workspace: &WireWorkspaceKey,
        sleep: impl FnMut(Duration) -> F,
        may_have_interest: &mut bool,
    ) -> Result<ServiceId, RemoteError> {
        use morino_ui_workspace::workspace::{AcquireError, acquire};

        let service = acquire(
            workspace,
            |operation, arguments| self.call_async(operation, arguments),
            |error| matches!(error, RemoteError::Operation(error) if error.code == ErrorCode::Busy),
            sleep,
            may_have_interest,
        )
        .await
        .map_err(|error| match error {
            AcquireError::Lane(error) => error,
            AcquireError::Codec(error) => error.into(),
            AcquireError::Daemon(error) => error.into(),
            AcquireError::Timeout { workspace, seconds } => {
                RemoteError::ComposeTimeout { workspace, seconds }
            }
        })?;
        self.output_scopes.acquired(workspace.to_api()?);
        Ok(service)
    }

    /// Retain a workspace slot and return the identity that owns its service.
    pub fn acquire_workspace(
        &self,
        workspace: &WireWorkspaceKey,
    ) -> Result<ServiceId, RemoteError> {
        crate::async_runtime::block_on(self.acquire_workspace_async(workspace, tokio::time::sleep))
    }

    /// Open a bounded stream subscription for one acquired workspace.
    ///
    /// Events are demultiplexed by the reader thread, so a subscription never
    /// steals another operation's result. The daemon sends a snapshot in the
    /// reply and revisioned events after it; a resync asks the caller to
    /// resnapshot because events were dropped.
    pub fn subscribe(
        self: &Arc<Self>,
        workspace: &WireWorkspaceKey,
        resources: Vec<WireSubscriptionResource>,
    ) -> Result<(WireSubscribeReply, RemoteSubscription), RemoteError> {
        self.subscribe_mode(workspace, resources, WireSubscriptionMode::Full)
    }

    /// Independent observation facts, not a canonical backend snapshot, awaited asynchronously.
    pub(crate) async fn subscribe_workspace_control_async(
        self: &Arc<Self>,
        workspace: &WireWorkspaceKey,
        resources: Vec<WireSubscriptionResource>,
    ) -> Result<(WireSubscribeReply, RemoteSubscription), RemoteError> {
        self.subscribe_mode_async(workspace, resources, WireSubscriptionMode::WorkspaceControl)
            .await
    }

    /// Independent observation facts, not a canonical backend snapshot.
    pub fn subscribe_workspace_control(
        self: &Arc<Self>,
        workspace: &WireWorkspaceKey,
        resources: Vec<WireSubscriptionResource>,
    ) -> Result<(WireSubscribeReply, RemoteSubscription), RemoteError> {
        self.subscribe_mode(workspace, resources, WireSubscriptionMode::WorkspaceControl)
    }

    pub fn requests(&self) -> &Arc<Requests> {
        &self.requests
    }

    /// Weak handle to the one outbound lane, for ownership-leak checks.
    #[cfg(feature = "service-tests")]
    pub fn outbound_weak(&self) -> std::sync::Weak<dyn Any + Send + Sync> {
        Arc::downgrade(&self.outbound) as _
    }

    #[cfg(all(any(test, feature = "service-tests"), unix))]
    pub fn control_lane(&self) -> &Arc<ControlLane> {
        &self.control_lane
    }

    #[cfg(all(any(test, feature = "service-tests"), unix))]
    pub fn subscribe_local(self: &Arc<Self>) -> (u64, RemoteSubscription) {
        let id = self.control_lane.reserve_subscription_id();
        let stream = RemoteSubscription {
            client: self.clone(),
            local: LocalSubscription::register(&self.control_lane, id, None),
        };
        (id, stream)
    }

    pub(crate) fn shared_resource_any(
        &self,
        type_id: TypeId,
        init: SharedResourceInit,
    ) -> Arc<dyn Any + Send + Sync> {
        {
            let guard = self
                .shared_resources
                .lock()
                .unwrap_or_else(|poison| poison.into_inner());
            if let Some(existing) = guard.get(&type_id) {
                return Arc::clone(existing);
            }
        }
        let connector = self
            .output_connector
            .clone()
            .map(morino_ui_core::ipc::output::wrap_output_connector);
        let created = init(&self.requests, connector);
        let mut guard = self
            .shared_resources
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        Arc::clone(guard.entry(type_id).or_insert(created))
    }

    #[cfg(feature = "service-tests")]
    pub(crate) fn shared_resource<T: Clone + Send + Sync + 'static>(
        &self,
        init: impl FnOnce(
            &Arc<Requests>,
            Option<Arc<dyn morino_ui_core::ipc::output::OutputStreamConnector>>,
        ) -> T
        + Send
        + 'static,
    ) -> T {
        let boxed = self.shared_resource_any(
            TypeId::of::<T>(),
            Box::new(move |requests, connector| Arc::new(init(requests, connector))),
        );
        (*boxed)
            .downcast_ref::<T>()
            .expect("shared_resource initialized with consistent type")
            .clone()
    }

    async fn subscribe_mode_async(
        self: &Arc<Self>,
        workspace: &WireWorkspaceKey,
        resources: Vec<WireSubscriptionResource>,
        mode: WireSubscriptionMode,
    ) -> Result<(WireSubscribeReply, RemoteSubscription), RemoteError> {
        let (reply, local) = subscribe_workspace(
            &self.control_lane,
            workspace,
            resources,
            mode,
            |operation, arguments| self.call_async(operation, arguments),
        )
        .await
        .map_err(|error| match error {
            SubscribeError::Lane(error) => error,
            SubscribeError::Daemon(error) => RemoteError::Operation(error.to_api()),
            SubscribeError::IdentityMismatch => RemoteError::Unsupported(
                "the daemon answered a different subscription identity, scope, or mode".to_owned(),
            ),
        })?;
        Ok((
            reply,
            RemoteSubscription {
                client: self.clone(),
                local,
            },
        ))
    }

    fn subscribe_mode(
        self: &Arc<Self>,
        workspace: &WireWorkspaceKey,
        resources: Vec<WireSubscriptionResource>,
        mode: WireSubscriptionMode,
    ) -> Result<(WireSubscribeReply, RemoteSubscription), RemoteError> {
        crate::async_runtime::block_on(self.subscribe_mode_async(workspace, resources, mode))
    }

    pub(crate) fn send_without_wait(
        &self,
        operation: &str,
        arguments: Value,
    ) -> Result<(), RemoteError> {
        self.requests
            .send_without_wait(operation, arguments)
            .map_err(RemoteError::from)
    }

    pub fn register_members(
        self: &Arc<Self>,
        service: &ServiceId,
    ) -> Result<Members, RequestError> {
        Members::open(self.requests.clone(), service, self.clone())
    }

    pub(crate) fn register_surface(
        self: &Arc<Self>,
        service: &ServiceId,
        form_factor: ClientFormFactor,
    ) -> Result<SurfaceStream, RequestError> {
        SurfaceStream::open(self.requests.clone(), service, form_factor, self.clone())
    }

    pub(crate) fn register_host_agents(
        self: &Arc<Self>,
        service: &ServiceId,
    ) -> Result<crate::ipc::host_agents::HostAgentsStream, RequestError> {
        crate::ipc::host_agents::HostAgentsStream::open(
            self.requests.clone(),
            service,
            self.schema(),
            self.clone(),
        )
    }

    pub(crate) fn register_notifications(
        self: &Arc<Self>,
        service: &ServiceId,
    ) -> Result<crate::ipc::notifications::NotificationsStream, RequestError> {
        crate::ipc::notifications::NotificationsStream::open(
            self.requests.clone(),
            service,
            self.clone(),
        )
    }

    /// Diagnostic liveness of this physical lane.
    pub fn link_health(&self) -> LinkHealthSnapshot {
        self.outbound.link_health()
    }

    /// Immediately schedule a fast wake Ping on this lane.
    pub fn probe_wake_now(&self) {
        self.outbound.probe_wake_now();
    }

    /// Immediately schedule a non-disruptive Ping to measure round-trip latency on this lane.
    pub fn probe_latency_now(&self) {
        self.outbound.probe_latency_now();
    }

    /// Fail closed after an uncertain resource registration or withdrawal.
    /// The daemon reclaims connection-owned interests on EOF; accepted business
    /// work is not cancelled or replayed.
    pub fn disconnect(&self, reason: &str) {
        self.requests.disconnect(reason);
    }

    pub fn workspace_output_scope(&self, key: &WorkspaceKey) -> Arc<LeaseScope> {
        self.output_scopes.scope(key)
    }

    pub fn closed_reason(&self) -> Option<String> {
        self.invalidation().map(|failure| failure.detail)
    }

    /// The typed reason this connection became unusable, if it has.
    pub fn invalidation(&self) -> Option<Invalidation> {
        self.control_lane.first_failure()
    }

    /// Drop one observation lease without stopping daemon-owned execution.
    pub fn release_workspace(&self, workspace: &WireWorkspaceKey) -> Result<(), RemoteError> {
        if let Ok(key) = workspace.to_api() {
            self.output_scopes
                .revoke_workspace(&key, "workspace observation released");
        }
        morino_ui_workspace::workspace::release(&self.requests, workspace)
            .map_err(RemoteError::from)
    }

    pub(crate) async fn release_workspace_async(
        &self,
        workspace: &WireWorkspaceKey,
    ) -> Result<(), RemoteError> {
        if let Ok(key) = workspace.to_api() {
            self.output_scopes
                .revoke_workspace(&key, "workspace observation released");
        }
        morino_ui_workspace::workspace::release_async(&self.requests, workspace)
            .await
            .map_err(RemoteError::from)
    }

    /// Explicitly retire a workspace. Not a connection-close operation.
    pub fn retire_workspace(&self, workspace: &WireWorkspaceKey) -> Result<(), RemoteError> {
        if let Ok(key) = workspace.to_api() {
            self.output_scopes
                .revoke_workspace(&key, "workspace observation retired");
        }
        morino_ui_workspace::workspace::retire(&self.requests, workspace).map_err(RemoteError::from)
    }
}

#[cfg(test)]
fn control_lane(cancel: Box<dyn Transport>, output_scopes: &Arc<LeaseScopes>) -> Arc<ControlLane> {
    let output_scopes = output_scopes.clone();
    Arc::new(ControlLane::new(cancel, move |reason| {
        output_scopes.revoke_all_deferred(reason)
    }))
}

impl From<WriteError> for RemoteError {
    fn from(error: WriteError) -> Self {
        match error {
            WriteError::Closed(reason) => Self::Closed(reason),
            WriteError::Protocol(error) => Self::Protocol(error),
            WriteError::Transport(error) => Self::Transport(error),
            WriteError::Oversized { limit } => Self::Oversized { limit },
            WriteError::Unsupported(detail) => Self::Unsupported(detail),
        }
    }
}

fn tls_service_changed() -> RemoteError {
    RemoteError::Operation(BackendError::new(
        ErrorCode::StaleService,
        "secure connection belongs to a different daemon service",
    ))
}

impl From<ConnectError> for RemoteError {
    fn from(error: ConnectError) -> Self {
        match error {
            ConnectError::Handshake(LaneHandshakeError::Transport(error)) => error.into(),
            ConnectError::Reader(ReaderStartError::Transport(error)) => error.into(),
            ConnectError::Handshake(LaneHandshakeError::ServiceChanged)
            | ConnectError::ServiceChanged => tls_service_changed(),
            ConnectError::Reader(ReaderStartError::Thread(error)) => {
                Self::Closed(format!("starting the reader failed: {error}"))
            }
            ConnectError::Bootstrap(error) => error.into(),
        }
    }
}

impl From<RequestError> for RemoteError {
    fn from(error: RequestError) -> Self {
        match error {
            RequestError::Write(error) => error.into(),
            RequestError::Operation(error) => Self::Operation(error),
            RequestError::Decode(error) => Self::Decode(error),
            RequestError::Timeout => Self::Timeout,
            RequestError::PendingFull { limit } => Self::PendingFull { limit },
            RequestError::Unsupported(detail) => Self::Unsupported(detail),
            RequestError::Closed(detail) => Self::Closed(detail),
        }
    }
}
