//! The Send + Sync backend half a plugin worker may use.
//!
//! `DaemonBridge` is the UI-thread channel: it hands out NSH handles. A worker
//! runs off the UI thread, so it gets this raw, sendable capability instead.
//! The client implements it once over its connection; a feature wraps it in
//! its own private RPC client.

use std::{fmt, sync::mpsc};

use serde_json::Value;

use super::daemon::RpcError;

/// A raw byte stream usable from a worker thread.
pub trait SendBinaryStream: Send + 'static {
    fn send(&self, chunk: Vec<u8>) -> Result<(), RpcError>;
    fn poll_recv(&self) -> Option<Result<Vec<u8>, RpcError>>;
    fn close(&self);
}

/// One worker-side call's reply, delivered on a blocking channel.
pub struct WorkerReply {
    id: u64,
    receiver: mpsc::Receiver<Result<Value, RpcError>>,
}

impl WorkerReply {
    pub fn new(id: u64, receiver: mpsc::Receiver<Result<Value, RpcError>>) -> Self {
        Self { id, receiver }
    }

    pub fn id(&self) -> u64 {
        self.id
    }

    /// The reply if it already arrived, without blocking.
    pub fn try_take(&self) -> Option<Result<Value, RpcError>> {
        self.receiver.try_recv().ok()
    }

    /// Block until the reply arrives.
    pub fn wait(self) -> Result<Value, RpcError> {
        self.receiver
            .recv()
            .unwrap_or_else(|_| Err(RpcError::new("closed", "the reply channel was closed")))
    }
}

impl fmt::Debug for WorkerReply {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("WorkerReply")
            .field("id", &self.id)
            .finish()
    }
}

/// The backend capability a worker owns: Send + Sync, no NSH handles.
pub trait DaemonWorker: Send + Sync + 'static {
    /// Control-plane request/response.
    fn call(&self, method: &str, params: Value) -> WorkerReply;

    /// Data-plane raw bytes.
    fn open_stream(
        &self,
        endpoint: &str,
        params: Value,
    ) -> Result<Box<dyn SendBinaryStream>, RpcError>;

    /// The backend service identity, when the transport knows it.
    fn service(&self) -> Option<String> {
        None
    }

    /// The connection epoch, which changes on reconnect.
    fn epoch(&self) -> u64 {
        0
    }

    /// Whether the link is usable right now.
    fn is_connected(&self) -> bool {
        true
    }
}
