//! Correlated request and reply handling on one authenticated control connection.
use std::{
    fmt::{Display, Formatter},
    sync::{
        Arc,
        atomic::{AtomicU8, Ordering},
        mpsc,
    },
    task::{Context, Poll, Waker},
    thread,
    time::{Duration, Instant},
};

use morino_api::{BackendError, ErrorCode, WorkspaceKey, requests::RequestCounter};
use morino_protocol::{
    ErrorBody, OperationName, OperationRequest, OperationResult, Outcome, RequestId, ServerIdentity,
};
use morino_wire::{
    WIRE_SCHEMA_VERSION,
    error::{WireBackendError, WireErrorCode},
    lifecycle::{
        OPERATION_CLIENT_PRESENCE, OPERATION_REQUEST_CANCEL, OPERATION_REQUEST_INTENT_OUTCOME,
        OPERATION_REQUEST_OUTCOME, WireCancelReply, WireClientPresence, WireClientPresenceReply,
        WireClientPresenceRequest, WireIntentOperationKind, WireIntentOutcomeReply,
        WireIntentOutcomeRequest, WireRequestCancelRequest, WireRequestOutcomeRequest,
        WireRetainedOutcome,
    },
};
use serde_json::Value;

use crate::ipc::{
    control_lane::ControlLane,
    inbound::{Invalidation, InvalidationReason, PendingReply, RegistrationError, Reply},
    outbound::{Outbound, WriteError},
};

/// Longest a client waits for a single operation result.
pub const CALL_TIMEOUT: Duration = Duration::from_secs(130);

fn outcome_arguments(sequence: u64) -> Result<Value, RequestError> {
    Ok(serde_json::to_value(WireRequestOutcomeRequest {
        schema: WIRE_SCHEMA_VERSION,
        sequence,
    })?)
}

#[derive(Debug)]
pub enum RequestError {
    Write(WriteError),
    Operation(BackendError),
    Decode(serde_json::Error),
    Timeout,
    PendingFull { limit: usize },
    Unsupported(String),
    Closed(String),
}

impl Display for RequestError {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Write(WriteError::Transport(error)) => {
                write!(formatter, "the daemon lane failed: {error}")
            }
            Self::Write(WriteError::Protocol(error)) => {
                write!(formatter, "the daemon frame was refused: {error}")
            }
            Self::Write(WriteError::Oversized { limit }) => write!(
                formatter,
                "the request is larger than the {limit}-byte chunked-operation limit"
            ),
            Self::Operation(error) => {
                write!(formatter, "the daemon refused the operation: {error}")
            }
            Self::Decode(error) => {
                write!(formatter, "the daemon answer could not be read: {error}")
            }
            Self::Timeout => {
                formatter.write_str("the daemon did not answer before the client deadline")
            }
            Self::PendingFull { limit } => write!(
                formatter,
                "the client already waits for {limit} daemon answers; finish or drop one first"
            ),
            Self::Unsupported(detail)
            | Self::Closed(detail)
            | Self::Write(WriteError::Unsupported(detail) | WriteError::Closed(detail)) => {
                formatter.write_str(detail)
            }
        }
    }
}

impl From<WriteError> for RequestError {
    fn from(error: WriteError) -> Self {
        Self::Write(error)
    }
}

impl From<serde_json::Error> for RequestError {
    fn from(error: serde_json::Error) -> Self {
        Self::Decode(error)
    }
}

const CAP_CLIENT_PRESENCE: u8 = 1 << 0;
const CAP_LIVE_BASELINE: u8 = 1 << 1;
const CAP_CLIENT_INTENT_ID: u8 = 1 << 2;

pub struct Requests {
    control_lane: Arc<ControlLane>,
    outbound: Arc<Outbound>,
    server: ServerIdentity,
    request_counter: RequestCounter,
    sync_caps: AtomicU8,
}

pub type WorkspaceRequestLookup = Arc<dyn Fn(&WorkspaceKey) -> Option<Arc<Requests>> + Send + Sync>;

/// Neutral lookup service providing the active request lane for a workspace.
#[derive(Clone)]
pub struct WorkspaceRequestLane(pub WorkspaceRequestLookup);

impl WorkspaceRequestLane {
    pub fn new(
        lookup: impl Fn(&WorkspaceKey) -> Option<Arc<Requests>> + Send + Sync + 'static,
    ) -> Self {
        Self(Arc::new(lookup))
    }

    pub fn get(&self, workspace: &WorkspaceKey) -> Option<Arc<Requests>> {
        (self.0)(workspace)
    }
}

impl Drop for Requests {
    fn drop(&mut self) {
        self.control_lane.owner_dropped();
    }
}

impl Requests {
    pub fn new(outbound: Arc<Outbound>, server: ServerIdentity) -> Self {
        Self {
            control_lane: outbound.lane().clone(),
            outbound,
            server,
            request_counter: RequestCounter::default(),
            sync_caps: AtomicU8::new(0),
        }
    }

    /// Record optional sync-resilience features advertised by the daemon during bootstrap.
    pub fn set_sync_features(&self, features: &[String]) {
        let mut bits = 0u8;
        for feature in features {
            match feature.as_str() {
                morino_wire::lifecycle::FEATURE_CLIENT_PRESENCE => bits |= CAP_CLIENT_PRESENCE,
                morino_wire::lifecycle::FEATURE_CROSS_CONNECTION_INTENT => {
                    bits |= CAP_CLIENT_INTENT_ID
                }
                morino_wire::observe::FEATURE_LIVE_BASELINE => bits |= CAP_LIVE_BASELINE,
                _ => {}
            }
        }
        self.sync_caps.store(bits, Ordering::Release);
    }

    pub fn supports_client_presence(&self) -> bool {
        self.sync_caps.load(Ordering::Acquire) & CAP_CLIENT_PRESENCE != 0
    }

    pub fn supports_live_baseline(&self) -> bool {
        self.sync_caps.load(Ordering::Acquire) & CAP_LIVE_BASELINE != 0
    }

    pub fn supports_client_intent_id(&self) -> bool {
        self.sync_caps.load(Ordering::Acquire) & CAP_CLIENT_INTENT_ID != 0
    }

    pub fn lane(&self) -> &ControlLane {
        &self.control_lane
    }

    pub fn is_live(&self) -> bool {
        self.control_lane.first_failure().is_none()
    }

    /// Fail closed when connection-owned resource custody is uncertain.
    pub fn disconnect(&self, reason: &str) {
        self.control_lane.close(Invalidation {
            reason: InvalidationReason::Transport,
            error_code: None,
            detail: reason.to_owned(),
        });
    }

    pub fn server(&self) -> &ServerIdentity {
        &self.server
    }

    pub fn call<T: serde::de::DeserializeOwned>(
        &self,
        operation: &str,
        arguments: Value,
    ) -> Result<T, RequestError> {
        let sequence = self.reserve_request()?.sequence;
        self.start_call_at(sequence, operation, arguments, None)?
            .wait(self)
    }

    pub async fn call_async<T: serde::de::DeserializeOwned>(
        &self,
        operation: &str,
        arguments: Value,
    ) -> Result<T, RequestError> {
        let sequence = self.reserve_request()?.sequence;
        let receipt = self.start_call_at(sequence, operation, arguments, None)?;
        std::future::poll_fn(move |cx| receipt.poll_result(self, cx)).await
    }

    /// Send a cancellation request for an operation on this lane.
    pub fn cancel(&self, sequence: u64) -> Result<WireCancelReply, RequestError> {
        let args = serde_json::to_value(WireRequestCancelRequest {
            schema: WIRE_SCHEMA_VERSION,
            sequence,
        })?;
        self.call(OPERATION_REQUEST_CANCEL, args)
    }

    /// Inspect the retained outcome on the original lane without replaying the operation.
    pub fn retained_outcome(&self, sequence: u64) -> Result<WireRetainedOutcome, RequestError> {
        self.call(OPERATION_REQUEST_OUTCOME, outcome_arguments(sequence)?)
    }

    /// Read-only cross-connection lookup for an operation submitted with
    /// `client_intent_id`. Never executes or replays the operation.
    pub fn intent_outcome(
        &self,
        workspace: &WorkspaceKey,
        kind: WireIntentOperationKind,
        client_intent_id: &str,
    ) -> Result<WireIntentOutcomeReply, RequestError> {
        let args = serde_json::to_value(WireIntentOutcomeRequest {
            schema: WIRE_SCHEMA_VERSION,
            workspace: workspace.into(),
            kind,
            client_intent_id: client_intent_id.to_owned(),
        })?;
        self.call(OPERATION_REQUEST_INTENT_OUTCOME, args)
    }

    pub async fn intent_outcome_async(
        &self,
        workspace: &WorkspaceKey,
        kind: WireIntentOperationKind,
        client_intent_id: &str,
    ) -> Result<WireIntentOutcomeReply, RequestError> {
        let args = serde_json::to_value(WireIntentOutcomeRequest {
            schema: WIRE_SCHEMA_VERSION,
            workspace: workspace.into(),
            kind,
            client_intent_id: client_intent_id.to_owned(),
        })?;
        self.call_async(OPERATION_REQUEST_INTENT_OUTCOME, args)
            .await
    }

    /// Report connection-scoped presence (`Active` / `Background` / `Parked`) to
    /// adjust per-connection stream coalescing without affecting sibling clients.
    pub fn report_client_presence(
        &self,
        presence: WireClientPresence,
    ) -> Result<WireClientPresenceReply, RequestError> {
        let args = serde_json::to_value(WireClientPresenceRequest {
            schema: WIRE_SCHEMA_VERSION,
            presence,
        })?;
        self.call(OPERATION_CLIENT_PRESENCE, args)
    }

    pub async fn report_client_presence_async(
        &self,
        presence: WireClientPresence,
    ) -> Result<WireClientPresenceReply, RequestError> {
        let args = serde_json::to_value(WireClientPresenceRequest {
            schema: WIRE_SCHEMA_VERSION,
            presence,
        })?;
        self.call_async(OPERATION_CLIENT_PRESENCE, args).await
    }

    pub async fn retained_outcome_async(
        &self,
        sequence: u64,
    ) -> Result<WireRetainedOutcome, RequestError> {
        self.call_async(OPERATION_REQUEST_OUTCOME, outcome_arguments(sequence)?)
            .await
    }

    /// Reserve an original control identity without sending anything. The
    /// caller must retain this lane; a replacement cannot observe its ledger.
    pub fn reserve_request(&self) -> Result<RequestId, RequestError> {
        Ok(RequestId::new(
            self.server().backend_id.clone(),
            self.server().epoch,
            self.request_counter
                .reserve()
                .map_err(RequestError::Operation)?,
        ))
    }

    pub fn request_counter(&self) -> RequestCounter {
        self.request_counter.clone()
    }

    /// Writes the complete request on the business writer but does not wait for
    /// its result. Use from an I/O driver, not the UI thread or shared reader.
    pub fn start_call_at(
        &self,
        sequence: u64,
        operation: &str,
        arguments: Value,
        notify: Option<thread::Thread>,
    ) -> Result<Receipt, RequestError> {
        self.start_call(sequence, operation, arguments, notify, false)
    }

    /// Accept the protocol's fragmented reply on this exact registered request.
    pub fn start_fragmented_call_at(
        &self,
        sequence: u64,
        operation: &str,
        arguments: Value,
    ) -> Result<Receipt, RequestError> {
        self.start_call(sequence, operation, arguments, None, true)
    }

    fn start_call(
        &self,
        sequence: u64,
        operation: &str,
        arguments: Value,
        notify: Option<thread::Thread>,
        fragmented: bool,
    ) -> Result<Receipt, RequestError> {
        if let Some(reason) = self.control_lane.closed_reason() {
            return Err(RequestError::Closed(reason));
        }
        let name = OperationName::new(operation)
            .map_err(|error| RequestError::Unsupported(error.to_string()))?;
        let id = RequestId::new(self.server.backend_id.clone(), self.server.epoch, sequence);
        let request = OperationRequest {
            id: id.clone(),
            name,
            arguments,
        };
        let prepared = self.outbound.prepare(&request)?;
        let pending = self
            .control_lane
            .inbox
            .register(id, notify, fragmented)
            .map_err(|error| match error {
                RegistrationError::Full { limit } => RequestError::PendingFull { limit },
                RegistrationError::Duplicate => {
                    RequestError::Unsupported("request sequence is already in flight".into())
                }
            })?;
        let mut receipt = Receipt {
            lane: self.control_lane.clone(),
            pending,
            deadline: Instant::now(),
        };
        // From registration onward, all exits release only this exact waiter.
        if let Some(reason) = self.control_lane.closed_reason() {
            return Err(RequestError::Closed(reason));
        }
        self.outbound.send(prepared)?;
        receipt.deadline = Instant::now() + CALL_TIMEOUT;
        Ok(receipt)
    }

    fn checked_body(&self, result: OperationResult) -> Result<Value, RequestError> {
        let result = completed_body(result);
        if let Err(RequestError::Operation(error)) = &result
            && error.code == ErrorCode::StaleService
        {
            let reason = format!(
                "the daemon no longer serves this client epoch; reconnect and resnapshot: {}",
                error.detail
            );
            self.control_lane.close(Invalidation {
                reason: InvalidationReason::StaleEpoch,
                error_code: Some(error.code),
                detail: reason.clone(),
            });
            return Err(RequestError::Closed(reason));
        }
        result
    }

    /// Send a request without registering a pending reply. Payloads that do
    /// not fit one control frame use the same adaptive chunking as
    /// [`Self::start_call_at`].
    pub fn send_without_wait(&self, operation: &str, arguments: Value) -> Result<(), RequestError> {
        if let Some(reason) = self.control_lane.closed_reason() {
            return Err(RequestError::Closed(reason));
        }
        let name = OperationName::new(operation)
            .map_err(|error| RequestError::Unsupported(error.to_string()))?;
        let id = self.reserve_request()?;
        let request = OperationRequest {
            id,
            name,
            arguments,
        };
        let prepared = self.outbound.prepare(&request)?;
        self.outbound.send(prepared).map_err(RequestError::from)
    }
}

/// Generate a 128-bit random lowercase-hex `client_intent_id` for
/// cross-connection write deduplication and outcome reconciliation.
pub fn generate_client_intent_id() -> String {
    let mut bytes = [0u8; 16];
    let _ = getrandom::fill(&mut bytes);
    let mut out = String::with_capacity(32);
    for byte in bytes {
        use std::fmt::Write;
        let _ = write!(&mut out, "{byte:02x}");
    }
    out
}

/// An original call already written to this connection. Dropping the receipt
/// releases local interest only: never send a cancellation or replay the call.
#[must_use]
pub struct Receipt {
    lane: Arc<ControlLane>,
    pending: PendingReply,
    deadline: Instant,
}

impl Receipt {
    pub fn deadline(&self) -> Instant {
        self.deadline
    }

    pub fn wait<T: serde::de::DeserializeOwned>(
        self,
        client: &Requests,
    ) -> Result<T, RequestError> {
        let remaining = self.deadline.saturating_duration_since(Instant::now());
        self.decode(
            client,
            self.pending
                .wait(remaining)
                .map_err(|_| RequestError::Timeout)?,
        )
    }

    /// Only the command driver polls this receipt; the shared reader never waits.
    pub fn try_result<T: serde::de::DeserializeOwned>(
        &self,
        client: &Requests,
    ) -> Result<Option<T>, RequestError> {
        match self.pending.try_recv() {
            Ok(reply) => self.decode(client, reply).map(Some),
            Err(mpsc::TryRecvError::Empty) if Instant::now() < self.deadline => Ok(None),
            Err(_) => Err(RequestError::Timeout),
        }
    }

    pub fn register_waker(&self, waker: &Waker) {
        self.pending.register_waker(waker);
    }

    pub fn poll_result<T: serde::de::DeserializeOwned>(
        &self,
        client: &Requests,
        cx: &mut Context<'_>,
    ) -> Poll<Result<T, RequestError>> {
        self.register_waker(cx.waker());
        match self.try_result(client) {
            Ok(Some(value)) => Poll::Ready(Ok(value)),
            Ok(None) => Poll::Pending,
            Err(error) => Poll::Ready(Err(error)),
        }
    }

    fn decode<T: serde::de::DeserializeOwned>(
        &self,
        client: &Requests,
        reply: Reply,
    ) -> Result<T, RequestError> {
        if !Arc::ptr_eq(&self.lane, &client.control_lane) {
            return Err(RequestError::Unsupported(
                "receipt belongs to another connection".into(),
            ));
        }
        match reply {
            Reply::Result(result) => Ok(serde_json::from_value(client.checked_body(result)?)?),
            Reply::History(bytes) => Ok(serde_json::from_slice(&bytes)?),
        }
    }
}

fn completed_body(result: OperationResult) -> Result<Value, RequestError> {
    match result.outcome {
        Outcome::Completed { body } => Ok(body),
        Outcome::Failed { error } => Err(RequestError::Operation(operation_error(error))),
        Outcome::Cancelled => Err(RequestError::Operation(BackendError::new(
            ErrorCode::Cancelled,
            "the daemon cancelled this operation",
        ))),
        Outcome::Unknown { reason } => Err(RequestError::Operation(BackendError::new(
            ErrorCode::UnknownOutcome,
            reason,
        ))),
    }
}

fn operation_error(error: ErrorBody) -> BackendError {
    let raw = error.code.as_str();
    if raw == "unsupported_operation" {
        return BackendError::new(ErrorCode::Unsupported, error.message);
    }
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unknown_wire_error_codes_are_protocol_incompatibility() {
        let error = operation_error(ErrorBody::new("future_error", "new daemon"));
        assert_eq!(error.code, ErrorCode::SynchronizationFailed);
        assert!(error.detail.contains("future_error"));
    }

    #[test]
    fn a_stale_epoch_wire_code_maps_to_the_typed_stale_service_error() {
        let error = operation_error(ErrorBody::new("stale_epoch", "restarted"));
        assert_eq!(error.code, ErrorCode::StaleService);
    }
}
