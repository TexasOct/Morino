//! Wire messages exchanged between the relay Durable Object and its peers.
//!
//! All control messages are JSON text frames; relayed TLS records travel as
//! opaque binary WebSocket frames.
use serde::{Deserialize, Serialize};

pub const PATH_HEALTH: &str = "/health";
pub const PATH_HOST_CONTROL: &str = "/v1/host/control";
pub const PATH_HOST_STANDBY: &str = "/v1/host/standby";
pub const PATH_HOST_STREAM_PREFIX: &str = "/v1/host/stream/";
pub const PATH_CLIENT_CONNECT: &str = "/v1/connect";
pub const PATH_P2P_SIGNAL: &str = "/v1/p2p/signal";

pub const PING_TEXT: &str = "ping";
pub const PONG_TEXT: &str = "pong";

pub const MAX_PAIRING_STREAMS: usize = 2;
pub const MAX_P2P_SIGNAL_SESSIONS: usize = 16;
pub const DEFAULT_STANDBY_POOL: u8 = 2;
pub const MAX_STANDBY_POOL: u8 = 4;

fn is_zero_u8(value: &u8) -> bool {
    *value == 0
}

fn is_false(value: &bool) -> bool {
    !*value
}

/// Operating mode of an integrated `morino-relay-server`.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum RelayServerMode {
    #[default]
    Auto,
    RelayOnly,
    P2pOnly,
}

impl RelayServerMode {
    pub fn allows_relay(self) -> bool {
        matches!(self, Self::Auto | Self::RelayOnly)
    }

    pub fn allows_p2p(self) -> bool {
        matches!(self, Self::Auto | Self::P2pOnly)
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::RelayOnly => "relay-only",
            Self::P2pOnly => "p2p-only",
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StreamPurpose {
    Business,
    Pairing,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct P2pOfferPayload {
    pub session_id: String,
    pub device_id: String,
    pub ufrag: String,
    pub pwd: String,
    pub candidates: Vec<String>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct P2pAnswerPayload {
    pub session_id: String,
    pub ufrag: String,
    pub pwd: String,
    pub candidates: Vec<String>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct P2pCandidatePayload {
    pub session_id: String,
    pub candidate: String,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ControlToHost {
    Ready {
        host_id: String,
        #[serde(default, skip_serializing_if = "is_zero_u8")]
        standby_target: u8,
        #[serde(default, skip_serializing_if = "is_false")]
        p2p_supported: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        stun_addr: Option<String>,
    },
    OpenStream {
        stream_id: String,
        purpose: StreamPurpose,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        device_id: Option<String>,
    },
    P2pOffer(P2pOfferPayload),
    P2pCandidate(P2pCandidatePayload),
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
    P2pAnswer(P2pAnswerPayload),
    P2pCandidate(P2pCandidatePayload),
    P2pReject { session_id: String, reason: String },
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ClientP2pSignal {
    ServerInfo {
        p2p_supported: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        stun_addr: Option<String>,
    },
    Offer {
        ufrag: String,
        pwd: String,
        candidates: Vec<String>,
    },
    Answer {
        ufrag: String,
        pwd: String,
        candidates: Vec<String>,
    },
    Candidate {
        candidate: String,
    },
    Error {
        code: String,
        message: String,
    },
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ClientStreamSignal {
    Ready,
    Error { code: String, message: String },
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum HostStandbySignal {
    Assigned {
        stream_id: String,
        purpose: StreamPurpose,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        device_id: Option<String>,
    },
}
