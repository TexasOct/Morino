//! Correlated request/response exchange over one split transport.
//!
//! Reads run on a dedicated thread so results for concurrent operations arrive
//! even while another caller is waiting; every request is keyed by its protocol
//! id and only the matching result releases the waiter.
use std::{
    collections::{HashMap, VecDeque},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU64, Ordering},
        mpsc,
    },
    thread,
    time::{Duration, Instant},
};

use octarium_api::{BackendError, ErrorCode};
use octarium_client_ipc::{Connection, ConnectionError, LaneHandshakeError, negotiate_lane};
use octarium_protocol::{
    CHUNK_REASSEMBLY_TIMEOUT, ChannelId, ChunkAssembler, ChunkTarget, CodecError, ErrorBody,
    FrameKind, Hello, HistoryData, OperationName, OperationRequest, OperationResult, Outcome,
    RequestId, ServerIdentity, deserialize, encode, serialize, split_borrowed,
};
use octarium_sync::PoisonExt;
use octarium_transport::{
    DuplexTransport, FrameLane, HandshakeError, Transport, TransportError, send_frame,
};
use octarium_wire::{
    WIRE_SCHEMA_VERSION,
    catalog::{
        OPERATION_BOOTSTRAP, OPERATION_WORKSPACE_ACQUIRE, OPERATION_WORKSPACE_POLL,
        OPERATION_WORKSPACE_RESOLVE, OPERATION_WORKSPACE_RETIRE, WireBootstrap,
        WireWorkspaceDefinition, WireWorkspacePoll,
    },
    error::{WireBackendError, WireErrorCode},
    ids::WireWorkspaceKey,
    lifecycle::{
        OPERATION_SUBSCRIBE, OPERATION_UNSUBSCRIBE, WireResync, WireSubscribeReply,
        WireSubscribeResult, WireSubscriptionEvent, WireSubscriptionResource, WireUnsubscribed,
    },
};

/// Longest a client waits for a single operation result.
pub const CALL_TIMEOUT: Duration = Duration::from_secs(130);
/// How often workspace composition is polled while the client waits.
const ACQUIRE_POLL: Duration = Duration::from_millis(10);
/// Longest a client waits for a workspace slot to compose.
const ACQUIRE_TIMEOUT: Duration = Duration::from_secs(60);
/// A client refuses new calls instead of retaining an unbounded waiter map.
const MAX_PENDING: usize = 256;
/// Control traffic starts above this base so its connection-scoped sequence
/// space stays disjoint from `Backend` request ids, which are sent verbatim and
/// therefore must be addressable by `request.cancel` / `request.outcome`.
const CONTROL_SEQUENCE_BASE: u64 = 1 << 40;
/// Events buffered per subscription before the caller is told to resync.
pub const MAX_SUBSCRIPTION_EVENTS: usize = 256;

mod control_lane;
pub(crate) mod git_overview;
mod heartbeat;
pub(crate) mod members;
mod reader;
pub(crate) mod session_detail;
mod subscription;
use control_lane::ControlLane;
pub use heartbeat::{LinkHealth, LinkHealthSnapshot};
#[cfg(test)]
use reader::invalidation_reason;
use subscription::SubscriptionQueue;
pub use subscription::{RemoteSubscription, SubscriptionFrame};

#[cfg(test)]
mod tests;

/// Why a live daemon connection stopped being usable.
///
/// This is deliberately neutral: desktop code can choose to reconnect, show
/// the reason, or keep an uncertain in-flight result unresolved. The client
/// never replays a command on its behalf.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum InvalidationReason {
    /// The daemon closed the socket or the operating system reported EOF.
    EndOfStream,
    /// The daemon sent bytes this client could not accept.
    Protocol,
    /// The daemon epoch changed; the old service identity is no longer valid.
    StaleEpoch,
    /// The transport failed for a reason other than an orderly EOF.
    Transport,
    /// A workspace observation bridge failed while the transport may be live.
    ObservationFailed,
}

impl InvalidationReason {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::EndOfStream => "end-of-stream",
            Self::Protocol => "protocol",
            Self::StaleEpoch => "stale-epoch",
            Self::Transport => "transport",
            Self::ObservationFailed => "observation-failed",
        }
    }
}

/// A surfaced invalidation with the reason and the daemon's detail text.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Invalidation {
    pub reason: InvalidationReason,
    /// Typed API cause when an observation or operation supplied one. Detail
    /// remains presentation-only and must never be parsed or durably logged.
    pub error_code: Option<ErrorCode>,
    pub detail: String,
}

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

enum Reply {
    Result(OperationResult),
    History(Vec<u8>),
}

#[derive(Default)]
struct CallWake {
    thread: Option<thread::Thread>,
    waker: Mutex<Option<std::task::Waker>>,
}

struct PendingCall {
    sender: mpsc::Sender<Reply>,
    registration: Arc<CallWake>,
    // Only a solicited history query may assemble a stream; timeout or lane
    // invalidation drops the partial page along with its waiter.
    history: Option<Vec<u8>>,
}

impl PendingCall {
    fn deliver(self, reply: Reply) {
        let _ = self.sender.send(reply);
        if let Some(driver) = self.registration.thread.as_ref() {
            driver.unpark();
        }
        if let Some(waker) = self.registration.waker.lock_or_recover().take() {
            waker.wake();
        }
    }
}

type PendingCalls = HashMap<RequestId, PendingCall>;

/// An original call already written to this connection. Dropping the receipt
/// releases local interest only: never send a cancellation or replay the call.
#[must_use]
pub(crate) struct RemoteReceipt {
    lane: Arc<ControlLane>,
    id: RequestId,
    registration: Arc<CallWake>,
    receiver: mpsc::Receiver<Reply>,
    deadline: Instant,
}

impl RemoteReceipt {
    pub(crate) fn deadline(&self) -> Instant {
        self.deadline
    }

    pub(crate) fn wait<T: serde::de::DeserializeOwned>(
        self,
        client: &RemoteClient,
    ) -> Result<T, RemoteError> {
        let remaining = self.deadline.saturating_duration_since(Instant::now());
        self.decode(
            client,
            self.receiver
                .recv_timeout(remaining)
                .map_err(|_| RemoteError::Timeout)?,
        )
    }

    /// Only the command driver polls this receipt; the shared reader never waits.
    pub(crate) fn try_result<T: serde::de::DeserializeOwned>(
        &self,
        client: &RemoteClient,
    ) -> Result<Option<T>, RemoteError> {
        match self.receiver.try_recv() {
            Ok(reply) => self.decode(client, reply).map(Some),
            Err(mpsc::TryRecvError::Empty) if Instant::now() < self.deadline => Ok(None),
            Err(_) => Err(RemoteError::Timeout),
        }
    }

    pub(crate) fn register_waker(&self, waker: &std::task::Waker) {
        let mut slot = self.registration.waker.lock_or_recover();
        if !slot
            .as_ref()
            .is_some_and(|existing| existing.will_wake(waker))
        {
            *slot = Some(waker.clone());
        }
    }

    pub(crate) fn poll_result<T: serde::de::DeserializeOwned>(
        &self,
        client: &RemoteClient,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<Result<T, RemoteError>> {
        self.register_waker(cx.waker());
        match self.try_result(client) {
            Ok(Some(value)) => std::task::Poll::Ready(Ok(value)),
            Ok(None) => std::task::Poll::Pending,
            Err(error) => std::task::Poll::Ready(Err(error)),
        }
    }

    fn decode<T: serde::de::DeserializeOwned>(
        &self,
        client: &RemoteClient,
        reply: Reply,
    ) -> Result<T, RemoteError> {
        if !Arc::ptr_eq(&self.lane, &client.control_lane) {
            return Err(RemoteError::Unsupported(
                "receipt belongs to another connection".into(),
            ));
        }
        match reply {
            Reply::Result(result) => Ok(serde_json::from_value(client.checked_body(result)?)?),
            Reply::History(bytes) => Ok(serde_json::from_slice(&bytes)?),
        }
    }
}

impl Drop for RemoteReceipt {
    fn drop(&mut self) {
        let mut calls = self.lane.pending_calls.lock_or_recover();
        if calls
            .get(&self.id)
            .is_some_and(|call| Arc::ptr_eq(&call.registration, &self.registration))
        {
            calls.remove(&self.id);
        }
    }
}

/// One live connection to a daemon, shared by every remote backend it serves.
pub struct RemoteClient {
    writer: Mutex<Box<dyn Transport>>,
    cancel: Arc<Mutex<Box<dyn Transport>>>,
    heartbeat: Arc<Mutex<heartbeat::Heartbeat>>,
    pub(super) output_connector: Option<Arc<dyn octarium_transport::OutputConnector>>,
    pub(super) output_sequence: Mutex<u64>,
    session: octarium_transport::Session,
    next_sequence: AtomicU64,
    next_subscription: AtomicU64,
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
        let cancel = Arc::new(Mutex::new(cancel));
        let control_lane = Arc::new(ControlLane::default());
        let heartbeat = Arc::new(Mutex::new(heartbeat::Heartbeat::new(Instant::now())));
        let reader_state = reader::ReaderState {
            control_lane: control_lane.clone(),
            server: session.server.clone(),
            heartbeat: heartbeat.clone(),
            cancel: cancel.clone(),
        };
        if let Err(error) = reader::spawn_reader(connection, reader_state) {
            let _ = cancel.lock_or_recover().shutdown();
            return Err(error);
        }
        let client = Arc::new(Self {
            writer: Mutex::new(writer),
            cancel,
            heartbeat,
            output_connector,
            output_sequence: Mutex::new(0),
            session,
            next_sequence: AtomicU64::new(CONTROL_SEQUENCE_BASE),
            next_subscription: AtomicU64::new(0),
            control_lane,
        });
        if let Err(error) = heartbeat::spawn(&client) {
            client.disconnect("heartbeat monitor could not start");
            return Err(error);
        }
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
        let sequence = self.next_sequence.fetch_add(1, Ordering::Relaxed) + 1;
        self.call_at(sequence, operation, arguments)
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
        let sequence = self.next_sequence.fetch_add(1, Ordering::Relaxed) + 1;
        self.call_at_async(sequence, operation, arguments).await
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

    /// Reserve an original control identity without sending anything. The
    /// caller must retain this lane; a replacement cannot observe its ledger.
    pub(crate) fn reserve_request(&self) -> Result<RequestId, RemoteError> {
        let previous = self
            .next_sequence
            .try_update(Ordering::Relaxed, Ordering::Relaxed, |value| {
                value.checked_add(1)
            })
            .map_err(|_| {
                RemoteError::Closed("the control request identity space is exhausted".into())
            })?;
        Ok(RequestId::new(
            self.server().backend_id.clone(),
            self.server().epoch,
            previous + 1,
        ))
    }

    /// Writes the complete request on the business writer but does not wait for
    /// its result. Use from an I/O driver, not the UI thread or shared reader.
    pub(crate) fn start_call_at(
        &self,
        sequence: u64,
        operation: &str,
        arguments: serde_json::Value,
        notify: Option<thread::Thread>,
    ) -> Result<RemoteReceipt, RemoteError> {
        if let Some(reason) = self.closed_reason() {
            return Err(RemoteError::Closed(reason));
        }
        let name = OperationName::new(operation)
            .map_err(|error| RemoteError::Unsupported(error.to_string()))?;
        let id = RequestId::new(
            self.session.server.backend_id.clone(),
            self.session.server.epoch,
            sequence,
        );
        let history = operation == octarium_wire::catalog::OPERATION_QUERY
            && arguments["query"]["kind"].as_str() == Some("session_history_page");
        let request = OperationRequest {
            id: id.clone(),
            name,
            arguments,
        };
        let frames = request_frames(&request, &self.session.limits)?;
        let (sender, receiver) = mpsc::channel();
        let registration = Arc::new(CallWake {
            thread: notify,
            waker: Mutex::new(None),
        });
        {
            let mut pending = self.control_lane.pending_calls.lock_or_recover();
            if pending.len() >= MAX_PENDING {
                return Err(RemoteError::PendingFull { limit: MAX_PENDING });
            }
            if pending.contains_key(&id) {
                return Err(RemoteError::Unsupported(
                    "request sequence is already in flight".into(),
                ));
            }
            pending.insert(
                id.clone(),
                PendingCall {
                    sender,
                    registration: registration.clone(),
                    history: history.then(Vec::new),
                },
            );
        }
        let mut receipt = RemoteReceipt {
            lane: self.control_lane.clone(),
            id,
            registration,
            receiver,
            deadline: Instant::now(),
        };
        // From registration onward, all exits release only this exact waiter.
        if let Some(reason) = self.closed_reason() {
            return Err(RemoteError::Closed(reason));
        }
        self.send_frames(frames)?;
        receipt.deadline = Instant::now() + CALL_TIMEOUT;
        Ok(receipt)
    }

    fn checked_body(&self, result: OperationResult) -> Result<serde_json::Value, RemoteError> {
        let result = completed_body(result);
        if let Err(RemoteError::Operation(error)) = &result
            && error.code == ErrorCode::StaleService
        {
            let reason = format!(
                "the daemon no longer serves this client epoch; reconnect and resnapshot: {}",
                error.detail
            );
            self.mark_invalidated(
                InvalidationReason::StaleEpoch,
                Some(error.code),
                reason.clone(),
            );
            return Err(RemoteError::Closed(reason));
        }
        result
    }

    /// Resolve a registered project root to its workspace identity.
    pub fn resolve_workspace(
        &self,
        root: &std::path::Path,
    ) -> Result<WireWorkspaceDefinition, RemoteError> {
        let arguments = serde_json::json!({
            "root": root.to_string_lossy(),
        });
        self.call(OPERATION_WORKSPACE_RESOLVE, arguments)
    }

    async fn call_retry_busy_async<
        T: serde::de::DeserializeOwned,
        F: std::future::Future<Output = ()>,
    >(
        &self,
        workspace: &WireWorkspaceKey,
        started: std::time::Instant,
        operation: &str,
        arguments: serde_json::Value,
        sleep: &mut impl FnMut(Duration) -> F,
    ) -> Result<T, RemoteError> {
        loop {
            match self.call_async(operation, arguments.clone()).await {
                Ok(value) => return Ok(value),
                Err(RemoteError::Operation(error)) if error.code == ErrorCode::Busy => {
                    if started.elapsed() >= ACQUIRE_TIMEOUT {
                        return Err(RemoteError::ComposeTimeout {
                            workspace: workspace.workspace.clone(),
                            seconds: ACQUIRE_TIMEOUT.as_secs(),
                        });
                    }
                    sleep(ACQUIRE_POLL).await;
                }
                Err(error) => return Err(error),
            }
        }
    }

    /// Retain a workspace slot asynchronously without blocking the caller's thread.
    pub(crate) async fn acquire_workspace_async<F: std::future::Future<Output = ()>>(
        &self,
        workspace: &WireWorkspaceKey,
        mut sleep: impl FnMut(Duration) -> F,
    ) -> Result<octarium_api::ServiceId, RemoteError> {
        let started = std::time::Instant::now();
        let mut poll: WireWorkspacePoll = self
            .call_retry_busy_async(
                workspace,
                started,
                OPERATION_WORKSPACE_ACQUIRE,
                serde_json::json!({ "workspace": workspace }),
                &mut sleep,
            )
            .await?;
        loop {
            match poll {
                WireWorkspacePoll::Ready { service, .. } => {
                    let service = service.to_api()?;
                    self.control_lane
                        .output_scopes
                        .acquired(workspace.to_api().map_err(RemoteError::from)?);
                    return Ok(service);
                }
                WireWorkspacePoll::Pending { ticket } => {
                    if started.elapsed() >= ACQUIRE_TIMEOUT {
                        return Err(RemoteError::ComposeTimeout {
                            workspace: workspace.workspace.clone(),
                            seconds: ACQUIRE_TIMEOUT.as_secs(),
                        });
                    }
                    sleep(ACQUIRE_POLL).await;
                    poll = self
                        .call_retry_busy_async(
                            workspace,
                            started,
                            OPERATION_WORKSPACE_POLL,
                            serde_json::json!({ "ticket": ticket }),
                            &mut sleep,
                        )
                        .await?;
                }
                WireWorkspacePoll::Failed { error, .. } => {
                    return Err(RemoteError::Operation(error.to_api()));
                }
            }
        }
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
        let id = self.next_subscription.fetch_add(1, Ordering::Relaxed) + 1;
        let queue = Arc::new(SubscriptionQueue::new(id));
        self.control_lane
            .subscriptions
            .lock_or_recover()
            .insert(id, queue.clone());
        let stream = RemoteSubscription {
            client: self.clone(),
            id,
            queue,
            stopped: AtomicBool::new(false),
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

    fn prepare_subscribe(
        &self,
        workspace: &WireWorkspaceKey,
        resources: Vec<WireSubscriptionResource>,
        mode: octarium_wire::lifecycle::WireSubscriptionMode,
    ) -> (u64, Arc<SubscriptionQueue>, serde_json::Value) {
        let id = self.next_subscription.fetch_add(1, Ordering::Relaxed) + 1;
        let queue = Arc::new(SubscriptionQueue::new(id));
        self.control_lane
            .subscriptions
            .lock_or_recover()
            .insert(id, queue.clone());
        let arguments = serde_json::to_value(octarium_wire::lifecycle::WireSubscribeRequest {
            schema: WIRE_SCHEMA_VERSION,
            workspace: workspace.clone(),
            subscription: id,
            resources,
            mode,
        })
        .expect("subscribe request contains only serializable values");
        (id, queue, arguments)
    }

    fn finish_subscribe(
        self: &Arc<Self>,
        id: u64,
        queue: Arc<SubscriptionQueue>,
        workspace: &WireWorkspaceKey,
        mode: octarium_wire::lifecycle::WireSubscriptionMode,
        reply: Result<WireSubscribeReply, RemoteError>,
    ) -> Result<(WireSubscribeReply, RemoteSubscription), RemoteError> {
        let reply = match reply {
            Ok(reply) => reply,
            Err(error) => {
                self.control_lane
                    .subscriptions
                    .lock_or_recover()
                    .remove(&id);
                return Err(error);
            }
        };
        if let WireSubscribeResult::Failed { error } = &reply.result {
            self.control_lane
                .subscriptions
                .lock_or_recover()
                .remove(&id);
            return Err(RemoteError::Operation(error.to_api()));
        }
        let valid = reply.subscription == id
            && match &reply.result {
                WireSubscribeResult::Snapshot { snapshot } => {
                    matches!(
                        mode,
                        octarium_wire::lifecycle::WireSubscriptionMode::Full
                            | octarium_wire::lifecycle::WireSubscriptionMode::WorkspaceControl
                    ) && snapshot.subscription == id
                        && &snapshot.workspace == workspace
                }
                WireSubscribeResult::MetadataSnapshot { snapshot } => {
                    mode == octarium_wire::lifecycle::WireSubscriptionMode::Metadata
                        && snapshot.subscription == id
                        && &snapshot.workspace == workspace
                }
                WireSubscribeResult::Failed { .. } => false,
            };
        if !valid {
            self.control_lane
                .subscriptions
                .lock_or_recover()
                .remove(&id);
            return Err(RemoteError::Unsupported(
                "the daemon answered a different subscription identity, scope, or mode".to_owned(),
            ));
        }
        Ok((
            reply,
            RemoteSubscription {
                client: self.clone(),
                id,
                queue,
                stopped: AtomicBool::new(false),
            },
        ))
    }

    async fn subscribe_mode_async(
        self: &Arc<Self>,
        workspace: &WireWorkspaceKey,
        resources: Vec<WireSubscriptionResource>,
        mode: octarium_wire::lifecycle::WireSubscriptionMode,
    ) -> Result<(WireSubscribeReply, RemoteSubscription), RemoteError> {
        let (id, queue, arguments) = self.prepare_subscribe(workspace, resources, mode);
        let reply = self.call_async(OPERATION_SUBSCRIBE, arguments).await;
        self.finish_subscribe(id, queue, workspace, mode, reply)
    }

    fn subscribe_mode(
        self: &Arc<Self>,
        workspace: &WireWorkspaceKey,
        resources: Vec<WireSubscriptionResource>,
        mode: octarium_wire::lifecycle::WireSubscriptionMode,
    ) -> Result<(WireSubscribeReply, RemoteSubscription), RemoteError> {
        crate::async_runtime::block_on(self.subscribe_mode_async(workspace, resources, mode))
    }

    fn unsubscribe(&self, id: u64) -> Result<WireUnsubscribed, RemoteError> {
        self.call(
            OPERATION_UNSUBSCRIBE,
            serde_json::json!({ "schema": WIRE_SCHEMA_VERSION, "subscription": id }),
        )
    }

    async fn unsubscribe_async(&self, id: u64) -> Result<WireUnsubscribed, RemoteError> {
        self.call_async(
            OPERATION_UNSUBSCRIBE,
            serde_json::json!({ "schema": WIRE_SCHEMA_VERSION, "subscription": id }),
        )
        .await
    }

    /// Send a request without registering a pending reply. Payloads that do
    /// not fit one control frame use the same adaptive chunking as
    /// [`Self::call_at`].
    pub(crate) fn send_without_wait(
        &self,
        operation: &str,
        arguments: serde_json::Value,
    ) -> Result<(), RemoteError> {
        if let Some(reason) = self.closed_reason() {
            return Err(RemoteError::Closed(reason));
        }
        let name = OperationName::new(operation)
            .map_err(|error| RemoteError::Unsupported(error.to_string()))?;
        let sequence = self.next_sequence.fetch_add(1, Ordering::Relaxed) + 1;
        let id = RequestId::new(
            self.session.server.backend_id.clone(),
            self.session.server.epoch,
            sequence,
        );
        let request = OperationRequest {
            id,
            name,
            arguments,
        };
        let frames = request_frames(&request, &self.session.limits)?;
        self.send_frames(frames)
    }

    fn send_frames(&self, frames: Vec<Vec<u8>>) -> Result<(), RemoteError> {
        // Keep business batch admission ordered. Only the single pending
        // heartbeat may use a complete-frame boundary; another request cannot
        // interleave its chunks by racing for this mutex.
        let mut writer = self.writer.lock_or_recover();
        for frame in frames {
            if let Some(reason) = self.closed_reason() {
                return Err(RemoteError::Closed(reason));
            }
            let sent = (|| {
                self.send_pending_probe(writer.as_mut())
                    .map_err(RemoteError::Transport)?;
                // Ping IO can race the reader's terminal transition. Never
                // start another business frame after that observed fence.
                if let Some(reason) = self.closed_reason() {
                    return Err(RemoteError::Closed(reason));
                }
                send_frame(
                    writer.as_mut(),
                    &frame,
                    octarium_transport::FRAME_WRITE_TIMEOUT,
                )
                .map_err(RemoteError::Transport)
            })();
            match sent {
                Err(RemoteError::Transport(error)) => {
                    // Fence before releasing the writer, but run consumer
                    // wakeups only after unlocking it: callbacks may reenter.
                    self.record_write_failure();
                    drop(writer);
                    self.disconnect("request or heartbeat frame write failed");
                    return Err(RemoteError::Transport(error));
                }
                Err(error) => return Err(error),
                Ok(()) => {}
            }
            // Once the final frame has been sent, the original reply owns its
            // outcome even if a following EOF has already fenced this lane.
        }
        Ok(())
    }

    fn record_write_failure(&self) {
        self.control_lane.record_first_failure(Invalidation {
            reason: InvalidationReason::Transport,
            error_code: None,
            detail: "request frame write failed".into(),
        });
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
        self.control_lane.output_scopes.scope(key)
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
        self.control_lane.invalidate(Invalidation {
            reason,
            error_code,
            detail,
        });
        // Publishing an unusable lane must also release native connection custody,
        // including a stale-epoch refusal from a peer that keeps its I/O open.
        let _ = self.cancel.lock_or_recover().shutdown();
    }

    /// Drop one observation lease without stopping daemon-owned execution.
    pub fn release_workspace(&self, workspace: &WireWorkspaceKey) -> Result<(), RemoteError> {
        if let Ok(key) = workspace.to_api() {
            self.control_lane
                .output_scopes
                .revoke_workspace(&key, "workspace observation released");
        }
        self.call::<octarium_wire::catalog::WireRetired>(
            octarium_wire::catalog::OPERATION_WORKSPACE_RELEASE,
            serde_json::json!({ "schema": WIRE_SCHEMA_VERSION, "workspace": workspace }),
        )?;
        Ok(())
    }

    pub(crate) async fn release_workspace_async(
        &self,
        workspace: &WireWorkspaceKey,
    ) -> Result<(), RemoteError> {
        if let Ok(key) = workspace.to_api() {
            self.control_lane
                .output_scopes
                .revoke_workspace(&key, "workspace observation released");
        }
        self.call_async::<octarium_wire::catalog::WireRetired>(
            octarium_wire::catalog::OPERATION_WORKSPACE_RELEASE,
            serde_json::json!({ "schema": WIRE_SCHEMA_VERSION, "workspace": workspace }),
        )
        .await?;
        Ok(())
    }

    /// Explicitly retire a workspace. Not a connection-close operation.
    pub fn retire_workspace(&self, workspace: &WireWorkspaceKey) -> Result<(), RemoteError> {
        if let Ok(key) = workspace.to_api() {
            self.control_lane
                .output_scopes
                .revoke_workspace(&key, "workspace observation retired");
        }
        self.call::<octarium_wire::catalog::WireRetired>(
            OPERATION_WORKSPACE_RETIRE,
            serde_json::json!({ "workspace": workspace }),
        )?;
        Ok(())
    }
}

impl Drop for RemoteClient {
    fn drop(&mut self) {
        self.control_lane
            .output_scopes
            .revoke_all("daemon connection owner dropped");
        let _ = self.cancel.lock_or_recover().shutdown();
    }
}

fn tls_service_changed() -> RemoteError {
    RemoteError::Operation(BackendError::new(
        ErrorCode::StaleService,
        "secure connection belongs to a different daemon service",
    ))
}

fn request_frames(
    request: &OperationRequest,
    limits: &octarium_protocol::Limits,
) -> Result<Vec<Vec<u8>>, RemoteError> {
    match encode(FrameKind::Request, ChannelId::CONTROL, request, limits) {
        Ok(frame) => Ok(vec![frame]),
        Err(CodecError::FrameTooLarge { .. }) => {
            let bytes = serialize(request)?;
            if bytes.len() as u64 > u64::from(limits.max_chunked_bytes) {
                return Err(RemoteError::Oversized {
                    limit: u64::from(limits.max_chunked_bytes),
                });
            }
            let target = ChunkTarget::Request(request.id.clone());
            let chunks =
                split_borrowed(&target, request.id.sequence, &bytes).map_err(
                    |error| match error {
                        octarium_protocol::ChunkError::Oversized { limit, .. } => {
                            RemoteError::Oversized { limit }
                        }
                        other => RemoteError::Unsupported(format!(
                            "the request could not be chunked: {other}"
                        )),
                    },
                )?;
            chunks
                .into_iter()
                .map(|chunk| {
                    octarium_protocol::encode_chunk(&chunk, limits).map_err(RemoteError::Protocol)
                })
                .collect()
        }
        Err(error) => Err(RemoteError::Protocol(error)),
    }
}

fn completed_body(result: OperationResult) -> Result<serde_json::Value, RemoteError> {
    match result.outcome {
        Outcome::Completed { body } => Ok(body),
        Outcome::Failed { error } => Err(RemoteError::Operation(operation_error(error))),
        Outcome::Cancelled => Err(RemoteError::Operation(BackendError::new(
            ErrorCode::Cancelled,
            "the daemon cancelled this operation",
        ))),
        Outcome::Unknown { reason } => Err(RemoteError::Operation(BackendError::new(
            ErrorCode::UnknownOutcome,
            reason,
        ))),
    }
}

fn operation_error(error: ErrorBody) -> BackendError {
    let raw = error.code.as_str();
    let (code, detail) = match WireErrorCode::from_name(raw) {
        Some(code) => (code, error.message),
        None => (
            WireErrorCode::SynchronizationFailed,
            format!(
                "the daemon returned an unknown wire error code {raw:?}: {}",
                error.message
            ),
        ),
    };
    WireBackendError::new(code, detail).to_api()
}
