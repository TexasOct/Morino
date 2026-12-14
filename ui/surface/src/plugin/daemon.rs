//! The one business-agnostic backend channel.
//!
//! A plugin never receives a client service trait. It receives this bridge and
//! wraps it in its own private, strongly typed RPC client. The client
//! implements [`DaemonTransport`] once, routing method/topic/endpoint strings
//! to its connection. New plugins therefore need no client code.
//!
//! Control plane: [`DaemonBridge::call`] and [`DaemonBridge::subscribe`].
//! Data plane: [`DaemonBridge::open_stream`] for raw bytes (PTY output, large
//! file transfers) without JSON encoding.

use std::{
    cell::{Cell, RefCell},
    collections::HashMap,
    fmt,
    rc::Rc,
    sync::atomic::{AtomicU64, Ordering},
};

use nsh_core::prelude::{ReadSignal, SignalEquals, signal_with};

static NEXT_RPC_ID: AtomicU64 = AtomicU64::new(1);

/// Return a monotonically increasing identifier for transport RPC handles.
pub fn next_rpc_id() -> u64 {
    NEXT_RPC_ID.fetch_add(1, Ordering::Relaxed)
}

/// A control-plane failure.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RpcError {
    pub code: String,
    pub message: String,
}

impl RpcError {
    pub fn new(code: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            code: code.into(),
            message: message.into(),
        }
    }

    pub fn unavailable() -> Self {
        Self::new("unavailable", "no daemon connection")
    }
}

impl fmt::Display for RpcError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{}: {}", self.code, self.message)
    }
}

impl std::error::Error for RpcError {}

/// One fact delivered on a subscription.
#[derive(Clone, Debug, PartialEq)]
pub struct RpcEvent {
    pub topic: String,
    pub payload: serde_json::Value,
}

impl RpcEvent {
    pub fn new(topic: impl Into<String>, payload: serde_json::Value) -> Self {
        Self {
            topic: topic.into(),
            payload,
        }
    }
}

/// A bidirectional raw byte stream.
pub trait BinaryStream: 'static {
    fn send(&self, chunk: Vec<u8>) -> Result<(), RpcError>;
    fn poll_recv(&self) -> Option<Result<Vec<u8>, RpcError>>;
    fn close(&self);
}

/// The only backend channel a client implements.
pub trait DaemonTransport: 'static {
    /// Request/response, for example `"fs.read"` or `"git.status"`.
    fn call(&self, method: &str, params: serde_json::Value) -> PendingRpc;

    /// Streaming facts, for example `"session.transcript"`.
    fn subscribe(&self, topic: &str, params: serde_json::Value) -> RpcSubscription;

    /// Raw bytes, for example `"pty.io"`.
    fn open_stream(
        &self,
        endpoint: &str,
        params: serde_json::Value,
    ) -> Result<Box<dyn BinaryStream>, RpcError>;
}

/// A control-plane reply that settles later.
#[derive(Clone)]
pub struct PendingRpc {
    pub id: u64,
    result: ReadSignal<Option<Result<serde_json::Value, RpcError>>>,
    cancel: Rc<dyn Fn()>,
}

impl PendingRpc {
    pub fn new(
        id: u64,
        result: ReadSignal<Option<Result<serde_json::Value, RpcError>>>,
        cancel: Rc<dyn Fn()>,
    ) -> Self {
        Self { id, result, cancel }
    }

    /// A reply that already failed, for a disconnected bridge.
    pub fn failed(error: RpcError) -> Self {
        let value = signal_with(Some(Err(error)), SignalEquals::Never);
        Self {
            id: 0,
            result: value.read_only(),
            cancel: Rc::new(|| {}),
        }
    }

    pub fn settle(&self) -> Option<Result<serde_json::Value, RpcError>> {
        self.result.get()
    }

    pub fn is_settled(&self) -> bool {
        self.result.with(Option::is_some)
    }

    /// The settled reply decoded into the caller's own type.
    pub fn decode<T: serde::de::DeserializeOwned>(&self) -> Option<Result<T, RpcError>> {
        self.settle().map(|reply| {
            reply.and_then(|value| {
                serde_json::from_value(value)
                    .map_err(|error| RpcError::new("decode", error.to_string()))
            })
        })
    }

    pub fn cancel(&self) {
        (self.cancel)();
    }
}

impl fmt::Debug for PendingRpc {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("PendingRpc")
            .field("id", &self.id)
            .field("settled", &self.is_settled())
            .finish()
    }
}

/// A live subscription; dropping it cancels the stream.
pub struct RpcSubscription {
    pub id: u64,
    pub topic: String,
    events: ReadSignal<Vec<RpcEvent>>,
    cancel: Rc<dyn Fn()>,
    live: Rc<Cell<bool>>,
}

impl RpcSubscription {
    pub fn new(
        id: u64,
        topic: impl Into<String>,
        events: ReadSignal<Vec<RpcEvent>>,
        cancel: Rc<dyn Fn()>,
    ) -> Self {
        Self {
            id,
            topic: topic.into(),
            events,
            cancel,
            live: Rc::new(Cell::new(true)),
        }
    }

    /// Every event delivered so far on this subscription.
    pub fn events(&self) -> Vec<RpcEvent> {
        self.events.get()
    }

    /// Stop the stream now; dropping does the same.
    pub fn cancel(&self) {
        if self.live.replace(false) {
            (self.cancel)();
        }
    }
}

impl Drop for RpcSubscription {
    fn drop(&mut self) {
        self.cancel();
    }
}

impl fmt::Debug for RpcSubscription {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("RpcSubscription")
            .field("id", &self.id)
            .field("topic", &self.topic)
            .finish()
    }
}

/// Facts about the link behind the bridge, supplied by the client.
///
/// They are generic connection metadata, never feature types: a plugin can
/// read its service identity and liveness, but the surface does not know what
/// the plugin does with them.
#[derive(Clone, Default)]
pub struct LinkFacts {
    /// The backend service identity, as the daemon names it.
    pub service: Option<String>,
    /// The connection epoch, which changes when the link reconnects.
    pub epoch: Option<u64>,
    /// Live connection state, when the client publishes one.
    pub connected: Option<ReadSignal<bool>>,
}

impl LinkFacts {
    pub fn service(mut self, service: impl Into<String>) -> Self {
        self.service = Some(service.into());
        self
    }

    pub fn epoch(mut self, epoch: u64) -> Self {
        self.epoch = Some(epoch);
        self
    }

    pub fn connected(mut self, connected: ReadSignal<bool>) -> Self {
        self.connected = Some(connected);
        self
    }
}

/// The bridge every plugin gets: a thin, cloneable handle over the transport.
#[derive(Clone)]
pub struct DaemonBridge {
    transport: Rc<dyn DaemonTransport>,
    available: bool,
    facts: LinkFacts,
}

impl DaemonBridge {
    pub fn new(transport: Rc<dyn DaemonTransport>) -> Self {
        Self {
            transport,
            available: true,
            facts: LinkFacts::default(),
        }
    }

    /// A bridge with no backend; calls fail with [`RpcError::unavailable`].
    pub fn disconnected() -> Self {
        Self {
            transport: Rc::new(Unavailable),
            available: false,
            facts: LinkFacts::default(),
        }
    }

    /// Attach the client's generic connection metadata.
    pub fn with_facts(mut self, facts: LinkFacts) -> Self {
        self.facts = facts;
        self
    }

    pub fn is_available(&self) -> bool {
        self.available
    }

    /// The backend service identity, when the client supplied one.
    pub fn service(&self) -> Option<&str> {
        self.facts.service.as_deref()
    }

    /// The connection epoch, when the client supplied one.
    pub fn epoch(&self) -> Option<u64> {
        self.facts.epoch
    }

    /// Live connection state, when the client publishes one.
    pub fn connected(&self) -> Option<ReadSignal<bool>> {
        self.facts.connected
    }

    /// Live state if known, else whether the bridge has a transport at all.
    pub fn is_connected(&self) -> bool {
        self.facts
            .connected
            .map(|connected| connected.get())
            .unwrap_or(self.available)
    }

    pub fn call(&self, method: &str, params: serde_json::Value) -> PendingRpc {
        self.transport.call(method, params)
    }

    /// Call with a typed request body; a plugin's private RPC client wraps
    /// this with its own method names and reply types.
    pub fn call_with<T: serde::Serialize>(&self, method: &str, params: &T) -> PendingRpc {
        let value = serde_json::to_value(params).unwrap_or(serde_json::Value::Null);
        self.call(method, value)
    }

    pub fn subscribe(&self, topic: &str, params: serde_json::Value) -> RpcSubscription {
        self.transport.subscribe(topic, params)
    }

    pub fn open_stream(
        &self,
        endpoint: &str,
        params: serde_json::Value,
    ) -> Result<Box<dyn BinaryStream>, RpcError> {
        self.transport.open_stream(endpoint, params)
    }
}

impl Default for DaemonBridge {
    fn default() -> Self {
        Self::disconnected()
    }
}

/// One method handler registered on [`RpcRouter`].
pub type RpcCallHandler = Rc<dyn Fn(serde_json::Value) -> PendingRpc>;

/// Business-agnostic method router implementing [`DaemonTransport`].
#[derive(Clone, Default)]
pub struct RpcRouter {
    calls: Rc<RefCell<HashMap<&'static str, RpcCallHandler>>>,
}

impl RpcRouter {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn register_call(
        &self,
        method: &'static str,
        handler: impl Fn(serde_json::Value) -> PendingRpc + 'static,
    ) {
        self.calls.borrow_mut().insert(method, Rc::new(handler));
    }

    pub fn has_call(&self, method: &str) -> bool {
        self.calls.borrow().contains_key(method)
    }
}

impl DaemonTransport for RpcRouter {
    fn call(&self, method: &str, params: serde_json::Value) -> PendingRpc {
        let handler = self.calls.borrow().get(method).cloned();
        match handler {
            Some(handler) => handler(params),
            None => PendingRpc::failed(RpcError::new(
                "unsupported",
                format!("unsupported rpc method: {method}"),
            )),
        }
    }

    fn subscribe(&self, topic: &str, _params: serde_json::Value) -> RpcSubscription {
        let events = signal_with(Vec::new(), SignalEquals::Never);
        RpcSubscription::new(0, topic, events.read_only(), Rc::new(|| {}))
    }

    fn open_stream(
        &self,
        endpoint: &str,
        _params: serde_json::Value,
    ) -> Result<Box<dyn BinaryStream>, RpcError> {
        Err(RpcError::new(
            "unsupported",
            format!("binary stream not implemented: {endpoint}"),
        ))
    }
}

struct Unavailable;
impl DaemonTransport for Unavailable {
    fn call(&self, _method: &str, _params: serde_json::Value) -> PendingRpc {
        PendingRpc::failed(RpcError::unavailable())
    }

    fn subscribe(&self, topic: &str, _params: serde_json::Value) -> RpcSubscription {
        let events = signal_with(Vec::new(), SignalEquals::Never);
        RpcSubscription::new(0, topic, events.read_only(), Rc::new(|| {}))
    }

    fn open_stream(
        &self,
        _endpoint: &str,
        _params: serde_json::Value,
    ) -> Result<Box<dyn BinaryStream>, RpcError> {
        Err(RpcError::unavailable())
    }
}
