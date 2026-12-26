//! Shared JSON control messages for the Morino Cloudflare Worker relay.
//!
//! Mirrors `crates/relay/src/protocol.rs` wire shapes so native and Worker
//! deployments stay interchangeable for both daemon and client.
use serde::{Deserialize, Serialize};

pub const PING_TEXT: &str = "ping";
pub const PONG_TEXT: &str = "pong";
pub const MAX_PAIRING_STREAMS: usize = 2;
pub const MAX_P2P_SIGNAL_SESSIONS: usize = 16;
pub const DEFAULT_STANDBY_POOL: u8 = 2;
pub const MAX_STANDBY_POOL: u8 = 4;
pub const DEFAULT_WORKER_STUN_ADDR: &str = "stun.cloudflare.com:3478";

fn is_zero_u8(value: &u8) -> bool {
    *value == 0
}

fn is_false(value: &bool) -> bool {
    !*value
}

/// Operating mode controlled by the Worker `RELAY_MODE` environment variable.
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

    pub fn parse_env(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "relay-only" => Self::RelayOnly,
            "p2p-only" => Self::P2pOnly,
            _ => Self::Auto,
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
