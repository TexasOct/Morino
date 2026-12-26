//! Wire messages exchanged between the relay Durable Object and its peers.
//!
//! All control messages are JSON text frames; relayed TLS records travel as
//! opaque binary WebSocket frames.
use serde::{Deserialize, Serialize};

pub const PATH_HEALTH: &str = "/health";
pub const PATH_HOST_CONTROL: &str = "/v1/host/control";
pub const PATH_HOST_STREAM_PREFIX: &str = "/v1/host/stream/";
pub const PATH_CLIENT_CONNECT: &str = "/v1/connect";

pub const PING_TEXT: &str = "ping";
pub const PONG_TEXT: &str = "pong";

pub const MAX_PAIRING_STREAMS: usize = 2;

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StreamPurpose {
    Business,
    Pairing,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ControlToHost {
    Ready {
        host_id: String,
    },
    OpenStream {
        stream_id: String,
        purpose: StreamPurpose,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        device_id: Option<String>,
    },
    Error {
        code: String,
        message: String,
    },
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ControlFromHost {
    RevokeDevice { device_id: String },
    SyncRevocations { device_ids: Vec<String> },
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ClientStreamSignal {
    Ready,
    Error { code: String, message: String },
}
