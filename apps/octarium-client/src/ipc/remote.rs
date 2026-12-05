//! Correlated request/response exchange over one split transport.
//!
//! Reads run on a dedicated thread so results for concurrent operations arrive
//! even while another caller is waiting; every request is keyed by its protocol
//! id and only the matching result releases the waiter.
use std::{sync::Arc, thread, time::Duration};

use octarium_api::{BackendError, ErrorCode, requests::RequestCounter};
use octarium_client_ipc::LaneHandshakeError;
use octarium_client_ipc::bootstrap::{ConnectError, ConnectedLane};
use octarium_client_ipc::control_lane::ControlLane;
use octarium_client_ipc::inbound::ReaderStartError;
use octarium_protocol::{CodecError, Hello, RequestId, ServerIdentity};
#[cfg(test)]
use octarium_transport::Transport;
use octarium_transport::{DuplexTransport, FrameLane, HandshakeError, TransportError};
use octarium_wire::{
    catalog::{WireBootstrap, WireWorkspaceDefinition},
    error::WireBackendError,
    ids::WireWorkspaceKey,
    lifecycle::{WireSubscribeReply, WireSubscriptionResource, WireUnsubscribed},
};
#[cfg(test)]
use std::time::Instant;

pub(crate) mod session_detail;
mod subscription;
pub use octarium_client_ipc::inbound::{
    Invalidation, InvalidationReason, MAX_SUBSCRIPTION_EVENTS, SubscriptionFrame,
};
pub use octarium_client_ipc::outbound::{LinkHealth, LinkHealthSnapshot};
use octarium_client_ipc::outbound::{Outbound, WriteError};
pub use octarium_client_ipc::request::CALL_TIMEOUT;
use octarium_client_ipc::request::{Receipt, RequestError, Requests};
use octarium_client_ipc::subscription::LocalSubscription;
use octarium_client_workspace::subscription::{SubscribeError, subscribe_workspace};
use octarium_ui_terminal::daemon::{OutputScope, OutputScopes, PtyLane};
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
    Management(crate::management::ManagementError),
    Unauthorized(String),
    PendingFull { limit: usize },
    Oversized { limit: u64 },
    Unsupported(String),
    Closed(String),
}

impl std::fmt::Display for RemoteError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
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

/// One live connection to a daemon, shared by every remote backend it serves.
pub struct RemoteClient {
    outbound: Arc<Outbound>,
    output_scopes: Arc<OutputScopes>,
    pub(super) pty_lane: PtyLane,
    session: octarium_transport::Session,
    pub(super) requests: Arc<Requests>,
    control_lane: Arc<ControlLane>,
}

impl RemoteClient {
    /// Complete the handshake, start the reader and fetch the served catalog.
    pub fn connect(
        transport: impl DuplexTransport,
        hello: &Hello,
    ) -> Result<(Arc<Self>, WireBootstrap), RemoteError> {
        Self::connect_with_output(transport, hello, None)
    }

    pub(super) fn connect_with_output(
        transport: impl DuplexTransport,
        hello: &Hello,
        output_connector: Option<Arc<dyn octarium_transport::OutputConnector>>,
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
        output_connector: Option<Arc<dyn octarium_transport::OutputConnector>>,
    ) -> Result<(Arc<Self>, WireBootstrap), RemoteError> {
        Self::connect_lane_at(lane, hello, output_connector, None)
    }

    pub(super) fn connect_lane_at(
        lane: FrameLane,
        hello: &Hello,
        output_connector: Option<Arc<dyn octarium_transport::OutputConnector>>,
        expected: Option<&octarium_api::ServiceId>,
    ) -> Result<(Arc<Self>, WireBootstrap), RemoteError> {
        let output_scopes = Arc::new(OutputScopes::default());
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
        let client = Arc::new(Self {
            outbound: lane.outbound,
            output_scopes,
            pty_lane: PtyLane::new(lane.requests.clone(), output_connector),
            session: lane.session,
            requests: lane.requests,
            control_lane: lane.control_lane,
        });
        Ok((client, bootstrap))
    }

    pub fn session(&self) -> &octarium_transport::Session {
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
        arguments: serde_json::Value,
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
        arguments: serde_json::Value,
    ) -> Result<T, RemoteError> {
        self.start_call_at(sequence, operation, arguments, None)?
            .wait(self)
    }

    /// Send one operation and await its completed body without blocking the caller's thread.
    pub(crate) async fn call_async<T: serde::de::DeserializeOwned>(
        &self,
        operation: &str,
        arguments: serde_json::Value,
    ) -> Result<T, RemoteError> {
        self.requests
            .call_async(operation, arguments)
            .await
            .map_err(RemoteError::from)
    }

    /// Send one operation and return its completed body without interpreting it.
    pub fn call_value(
        &self,
        operation: &str,
        arguments: serde_json::Value,
    ) -> Result<serde_json::Value, RemoteError> {
        let id = self.reserve_request()?;
        self.call_at(id.sequence, operation, arguments)
    }

    pub(crate) fn reserve_request(&self) -> Result<RequestId, RemoteError> {
        self.requests.reserve_request().map_err(RemoteError::from)
    }

    pub(crate) fn request_counter(&self) -> RequestCounter {
        self.requests.request_counter()
    }

    pub(crate) fn start_call_at(
        &self,
        sequence: u64,
        operation: &str,
        arguments: serde_json::Value,
        notify: Option<thread::Thread>,
    ) -> Result<RemoteReceipt, RemoteError> {
        self.requests
            .start_call_at(sequence, operation, arguments, notify)
            .map(RemoteReceipt)
            .map_err(RemoteError::from)
    }

    pub(super) fn registry_authority(
        &self,
    ) -> Result<octarium_wire::registry::WireCapturedRegistryAuthority, RemoteError> {
        octarium_client_workspace::registry_exchange::authority(&self.requests)
            .map_err(RemoteError::from)
    }

    pub(super) fn registry(
        &self,
    ) -> Result<octarium_wire::catalog::WireRegistrySnapshot, RemoteError> {
        octarium_client_workspace::registry_exchange::snapshot(&self.requests)
            .map_err(RemoteError::from)
    }

    pub(super) async fn registry_async(
        &self,
    ) -> Result<octarium_wire::catalog::WireRegistrySnapshot, RemoteError> {
        octarium_client_workspace::registry_exchange::snapshot_async(&self.requests)
            .await
            .map_err(RemoteError::from)
    }

    /// Resolve a registered project root to its workspace identity.
    pub fn resolve_workspace(
        &self,
        root: &std::path::Path,
    ) -> Result<WireWorkspaceDefinition, RemoteError> {
        octarium_client_workspace::workspace_exchange::resolve(&self.requests, root)
            .map_err(RemoteError::from)
    }

    /// Retain a workspace slot on this lane and enable its output scope.
    pub(crate) async fn acquire_workspace_async<F: std::future::Future<Output = ()>>(
        &self,
        workspace: &WireWorkspaceKey,
        sleep: impl FnMut(Duration) -> F,
    ) -> Result<octarium_api::ServiceId, RemoteError> {
        self.acquire_workspace_tracked(workspace, sleep, &mut false)
            .await
    }

    pub(crate) async fn acquire_workspace_tracked<F: std::future::Future<Output = ()>>(
        &self,
        workspace: &WireWorkspaceKey,
        sleep: impl FnMut(Duration) -> F,
        may_have_interest: &mut bool,
    ) -> Result<octarium_api::ServiceId, RemoteError> {
        use octarium_client_workspace::workspace_exchange::{AcquireError, acquire};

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
    ) -> Result<octarium_api::ServiceId, RemoteError> {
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
        self.subscribe_mode(
            workspace,
            resources,
            octarium_wire::lifecycle::WireSubscriptionMode::Full,
        )
    }

    /// Independent observation facts, not a canonical backend snapshot, awaited asynchronously.
    pub(crate) async fn subscribe_workspace_control_async(
        self: &Arc<Self>,
        workspace: &WireWorkspaceKey,
        resources: Vec<WireSubscriptionResource>,
    ) -> Result<(WireSubscribeReply, RemoteSubscription), RemoteError> {
        self.subscribe_mode_async(
            workspace,
            resources,
            octarium_wire::lifecycle::WireSubscriptionMode::WorkspaceControl,
        )
        .await
    }

    /// Independent observation facts, not a canonical backend snapshot.
    pub fn subscribe_workspace_control(
        self: &Arc<Self>,
        workspace: &WireWorkspaceKey,
        resources: Vec<WireSubscriptionResource>,
    ) -> Result<(WireSubscribeReply, RemoteSubscription), RemoteError> {
        self.subscribe_mode(
            workspace,
            resources,
            octarium_wire::lifecycle::WireSubscriptionMode::WorkspaceControl,
        )
    }

    #[cfg(all(test, unix))]
    pub(crate) async fn subscribe_files_async(
        self: &Arc<Self>,
        workspace: &octarium_api::WorkspaceKey,
    ) -> Result<RemoteSubscription, RemoteError> {
        let id = self.control_lane.reserve_subscription_id();
        let stream = RemoteSubscription {
            client: self.clone(),
            local: LocalSubscription::register(&self.control_lane, id, None),
        };
        octarium_ui_files::directory_stream::open(&self.requests, id, workspace).await?;
        Ok(stream)
    }

    #[cfg(test)]
    pub(crate) fn requests(&self) -> &Arc<Requests> {
        &self.requests
    }

    async fn subscribe_mode_async(
        self: &Arc<Self>,
        workspace: &WireWorkspaceKey,
        resources: Vec<WireSubscriptionResource>,
        mode: octarium_wire::lifecycle::WireSubscriptionMode,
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
        mode: octarium_wire::lifecycle::WireSubscriptionMode,
    ) -> Result<(WireSubscribeReply, RemoteSubscription), RemoteError> {
        crate::async_runtime::block_on(self.subscribe_mode_async(workspace, resources, mode))
    }

    pub(crate) fn send_without_wait(
        &self,
        operation: &str,
        arguments: serde_json::Value,
    ) -> Result<(), RemoteError> {
        self.requests
            .send_without_wait(operation, arguments)
            .map_err(RemoteError::from)
    }

    pub(crate) fn subscription_lane(&self) -> &ControlLane {
        &self.control_lane
    }

    pub(crate) fn register_members(
        self: &Arc<Self>,
        service: &octarium_api::ServiceId,
    ) -> Result<octarium_client_workspace::members::Members, RequestError> {
        octarium_client_workspace::members::Members::open(
            self.requests.clone(),
            service,
            self.clone(),
        )
    }

    #[cfg(all(test, unix))]
    pub(crate) fn observe_git_overview(
        &self,
        service: &octarium_api::ServiceId,
        workspace: octarium_api::WorkspaceKey,
    ) -> Result<octarium_ui_git::ipc::overview::Overview, RequestError> {
        octarium_ui_git::ipc::overview::Overview::open(
            self.requests.clone(),
            &self.control_lane,
            service,
            workspace,
        )
    }

    /// Diagnostic liveness of this physical lane.
    pub fn link_health(&self) -> LinkHealthSnapshot {
        self.outbound.link_health()
    }

    /// Fail closed after an uncertain resource registration or withdrawal.
    /// The daemon reclaims connection-owned interests on EOF; accepted business
    /// work is not cancelled or replayed.
    pub(crate) fn disconnect(&self, reason: &str) {
        self.requests.disconnect(reason);
    }

    pub(super) fn workspace_output_scope(
        &self,
        key: &octarium_api::WorkspaceKey,
    ) -> Arc<OutputScope> {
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
        octarium_client_workspace::workspace_exchange::release(&self.requests, workspace)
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
        octarium_client_workspace::workspace_exchange::release_async(&self.requests, workspace)
            .await
            .map_err(RemoteError::from)
    }

    /// Explicitly retire a workspace. Not a connection-close operation.
    pub fn retire_workspace(&self, workspace: &WireWorkspaceKey) -> Result<(), RemoteError> {
        if let Ok(key) = workspace.to_api() {
            self.output_scopes
                .revoke_workspace(&key, "workspace observation retired");
        }
        octarium_client_workspace::workspace_exchange::retire(&self.requests, workspace)
            .map_err(RemoteError::from)
    }
}

#[cfg(test)]
fn control_lane(cancel: Box<dyn Transport>, output_scopes: &Arc<OutputScopes>) -> Arc<ControlLane> {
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
