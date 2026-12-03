//! Correlated request/response exchange over one split transport.
//!
//! Reads run on a dedicated thread so results for concurrent operations arrive
//! even while another caller is waiting; every request is keyed by its protocol
//! id and only the matching result releases the waiter.
use std::{
    sync::{Arc, Mutex},
    thread,
    time::{Duration, Instant},
};

use octarium_api::{BackendError, ErrorCode, requests::RequestCounter};
use octarium_client_ipc::control_lane::ControlLane;
use octarium_client_ipc::inbound::{ReaderStartError, spawn_reader};
use octarium_client_ipc::{Connection, LaneHandshakeError, negotiate_lane};
use octarium_protocol::{CodecError, Hello, RequestId, ServerIdentity};
use octarium_transport::{DuplexTransport, FrameLane, HandshakeError, Transport, TransportError};
use octarium_wire::{
    WIRE_SCHEMA_VERSION,
    catalog::{OPERATION_BOOTSTRAP, WireBootstrap, WireWorkspaceDefinition},
    error::WireBackendError,
    ids::WireWorkspaceKey,
    lifecycle::{WireSubscribeReply, WireSubscriptionResource, WireUnsubscribed},
};

pub(crate) mod git_overview;
pub(crate) mod members;
pub(crate) mod session_detail;
mod subscription;
use super::pty::output::OutputScopes;
pub use octarium_client_ipc::inbound::{
    Invalidation, InvalidationReason, MAX_SUBSCRIPTION_EVENTS, SubscriptionFrame,
};
pub use octarium_client_ipc::outbound::{LinkHealth, LinkHealthSnapshot};
use octarium_client_ipc::outbound::{Outbound, WriteError};
pub use octarium_client_ipc::request::CALL_TIMEOUT;
use octarium_client_ipc::request::{Receipt, RequestError, Requests};
use octarium_client_ipc::subscription::{LocalSubscription, SubscribeError, subscribe_workspace};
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
    pub(crate) fn deadline(&self) -> Instant {
        self.0.deadline()
    }

    pub(crate) fn wait<T: serde::de::DeserializeOwned>(
        self,
        client: &RemoteClient,
    ) -> Result<T, RemoteError> {
        self.0.wait(&client.requests).map_err(RemoteError::from)
    }

    pub(crate) fn try_result<T: serde::de::DeserializeOwned>(
        &self,
        client: &RemoteClient,
    ) -> Result<Option<T>, RemoteError> {
        self.0
            .try_result(&client.requests)
            .map_err(RemoteError::from)
    }

    pub(crate) fn register_waker(&self, waker: &std::task::Waker) {
        self.0.register_waker(waker);
    }

    pub(crate) fn poll_result<T: serde::de::DeserializeOwned>(
        &self,
        client: &RemoteClient,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<Result<T, RemoteError>> {
        self.0
            .poll_result(&client.requests, cx)
            .map_err(RemoteError::from)
    }
}

/// One live connection to a daemon, shared by every remote backend it serves.
pub struct RemoteClient {
    outbound: Arc<Outbound>,
    output_scopes: Arc<OutputScopes>,
    pub(super) output_connector: Option<Arc<dyn octarium_transport::OutputConnector>>,
    pub(super) output_sequence: Mutex<u64>,
    session: octarium_transport::Session,
    pub(super) requests: Requests,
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
        let (session, lane) =
            negotiate_lane(lane, hello, expected).map_err(|error| match error {
                LaneHandshakeError::Transport(error) => RemoteError::from(error),
                LaneHandshakeError::ServiceChanged => tls_service_changed(),
            })?;
        let FrameLane {
            reader,
            writer,
            cancel,
        } = lane;
        let connection = Connection::from_parts(reader, session.clone());
        let output_scopes = Arc::new(OutputScopes::default());
        let control_lane = control_lane(cancel, &output_scopes);
        let outbound = Arc::new(Outbound::new(writer, session.limits, control_lane.clone()));
        if let Err(error) = spawn_reader(
            connection,
            control_lane.clone(),
            outbound.heartbeat_events(),
        ) {
            control_lane.cancel_io();
            return Err(match error {
                ReaderStartError::Transport(error) => error.into(),
                ReaderStartError::Thread(error) => {
                    RemoteError::Closed(format!("starting the reader failed: {error}"))
                }
            });
        }
        let requests = Requests::new(outbound.clone(), session.server.clone());
        let client = Arc::new(Self {
            outbound,
            output_scopes,
            output_connector,
            output_sequence: Mutex::new(0),
            session,
            requests,
            control_lane,
        });
        let server = client.server().clone();
        client.outbound.start_monitor(move |snapshot| {
            crate::logging::heartbeat_degraded(
                &server,
                snapshot.health,
                snapshot.consecutive_misses,
            );
        });
        let bootstrap = (|| {
            let bootstrap: WireBootstrap =
                client.call(OPERATION_BOOTSTRAP, serde_json::json!({}))?;
            bootstrap.check_schema()?;
            if let Some(expected) = expected
                && &bootstrap.service.to_api()? != expected
            {
                return Err(tls_service_changed());
            }
            Ok::<_, RemoteError>(bootstrap)
        })();
        match bootstrap {
            Ok(bootstrap) => Ok((client, bootstrap)),
            Err(error) => {
                // A detached reader owns independent native I/O. Dropping just
                // the writer need not terminate it after bootstrap refusal.
                client.disconnect("backend bootstrap was refused");
                Err(error)
            }
        }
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

    pub(crate) async fn call_at_async<T: serde::de::DeserializeOwned>(
        &self,
        sequence: u64,
        operation: &str,
        arguments: serde_json::Value,
    ) -> Result<T, RemoteError> {
        let receipt = self.start_call_at(sequence, operation, arguments, None)?;
        std::future::poll_fn(move |cx| receipt.poll_result(self, cx)).await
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
        octarium_client_ipc::registry::authority(&self.requests).map_err(RemoteError::from)
    }

    pub(super) fn registry(
        &self,
    ) -> Result<octarium_wire::catalog::WireRegistrySnapshot, RemoteError> {
        octarium_client_ipc::registry::snapshot(&self.requests).map_err(RemoteError::from)
    }

    pub(super) async fn registry_async(
        &self,
    ) -> Result<octarium_wire::catalog::WireRegistrySnapshot, RemoteError> {
        octarium_client_ipc::registry::snapshot_async(&self.requests)
            .await
            .map_err(RemoteError::from)
    }

    /// Resolve a registered project root to its workspace identity.
    pub fn resolve_workspace(
        &self,
        root: &std::path::Path,
    ) -> Result<WireWorkspaceDefinition, RemoteError> {
        octarium_client_ipc::workspace::resolve(&self.requests, root).map_err(RemoteError::from)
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
        use octarium_client_ipc::workspace::{AcquireError, acquire};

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

    pub(crate) async fn subscribe_files_async(
        self: &Arc<Self>,
        workspace: WireWorkspaceKey,
    ) -> Result<RemoteSubscription, RemoteError> {
        use octarium_wire::files::{
            OPERATION_FILES_TREE, WireFilesTreeAction, WireFilesTreeRequest,
        };
        let id = self.control_lane.reserve_subscription_id();
        let stream = RemoteSubscription {
            client: self.clone(),
            local: LocalSubscription::register(&self.control_lane, id, None),
        };
        let ack: u64 = self
            .call_async(
                OPERATION_FILES_TREE,
                serde_json::to_value(WireFilesTreeRequest {
                    schema: WIRE_SCHEMA_VERSION,
                    subscription: id,
                    action: WireFilesTreeAction::Open {
                        workspace,
                        entry_deltas: true,
                    },
                })?,
            )
            .await?;
        if ack != id {
            return Err(RemoteError::Closed(
                "unexpected Files subscription acknowledgement".into(),
            ));
        }
        Ok(stream)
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

    /// Diagnostic liveness of this physical lane.
    pub fn link_health(&self) -> LinkHealthSnapshot {
        self.outbound.link_health()
    }

    /// Fail closed after an uncertain resource registration or withdrawal.
    /// The daemon reclaims connection-owned interests on EOF; accepted business
    /// work is not cancelled or replayed.
    pub(crate) fn disconnect(&self, reason: &str) {
        self.mark_invalidated(InvalidationReason::Transport, None, reason.to_owned());
    }

    pub(super) fn workspace_output_scope(
        &self,
        key: &octarium_api::WorkspaceKey,
    ) -> Arc<super::pty::output::OutputScope> {
        self.output_scopes.scope(key)
    }

    pub fn closed_reason(&self) -> Option<String> {
        self.invalidation().map(|failure| failure.detail)
    }

    /// The typed reason this connection became unusable, if it has.
    pub fn invalidation(&self) -> Option<Invalidation> {
        self.control_lane.first_failure()
    }

    fn mark_invalidated(
        &self,
        reason: InvalidationReason,
        error_code: Option<ErrorCode>,
        detail: String,
    ) {
        self.control_lane.close(Invalidation {
            reason,
            error_code,
            detail,
        });
    }

    /// Drop one observation lease without stopping daemon-owned execution.
    pub fn release_workspace(&self, workspace: &WireWorkspaceKey) -> Result<(), RemoteError> {
        if let Ok(key) = workspace.to_api() {
            self.output_scopes
                .revoke_workspace(&key, "workspace observation released");
        }
        octarium_client_ipc::workspace::release(&self.requests, workspace)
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
        octarium_client_ipc::workspace::release_async(&self.requests, workspace)
            .await
            .map_err(RemoteError::from)
    }

    /// Explicitly retire a workspace. Not a connection-close operation.
    pub fn retire_workspace(&self, workspace: &WireWorkspaceKey) -> Result<(), RemoteError> {
        if let Ok(key) = workspace.to_api() {
            self.output_scopes
                .revoke_workspace(&key, "workspace observation retired");
        }
        octarium_client_ipc::workspace::retire(&self.requests, workspace).map_err(RemoteError::from)
    }
}

impl Drop for RemoteClient {
    fn drop(&mut self) {
        self.control_lane.owner_dropped();
    }
}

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
