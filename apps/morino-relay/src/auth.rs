//! `MorinoRelayV1` edge HMAC verification for Cloudflare Workers.
//!
//! Mirrors `crates/relay/src/auth.rs` identically so every derived subkey,
//! claim field, expiry check, and constant-time MAC check matches byte-for-byte.
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use hmac::{Hmac, KeyInit, Mac};
use serde::{Deserialize, Serialize};
use sha2::Sha256;
use subtle::ConstantTimeEq;

type HmacSha256 = Hmac<Sha256>;

pub const AUTHORIZATION_SCHEME: &str = "MorinoRelayV1";
pub const PROTOCOL_VERSION: u8 = 1;
pub const MAX_CLOCK_SKEW_SECS: u64 = 60;
pub const MAX_HOST_CLIENT_TTL_SECS: u64 = 120;
pub const MAX_PAIR_TTL_SECS: u64 = 300;
pub const MAX_HEADER_BYTES: usize = 2048;

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RelayRole {
    Host,
    Client,
    Pair,
}

impl RelayRole {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Host => "host",
            Self::Client => "client",
            Self::Pair => "pair",
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RelayClaims {
    pub v: u8,
    pub role: RelayRole,
    pub host_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub device_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stream_id: Option<String>,
    pub iat: u64,
    pub exp: u64,
    pub nonce: String,
}

fn hmac_sha256(key: &[u8], message: &[u8]) -> [u8; 32] {
    let mut mac = HmacSha256::new_from_slice(key).expect("HMAC accepts any key length");
    mac.update(message);
    let bytes = mac.finalize().into_bytes();
    let mut out = [0u8; 32];
    out.copy_from_slice(&bytes);
    out
}

fn derive_host_key(secret: &[u8], host_id: &str) -> [u8; 32] {
    let mut msg = Vec::with_capacity(21 + host_id.len());
    msg.extend_from_slice(b"morino-relay-v1:host:");
    msg.extend_from_slice(host_id.as_bytes());
    hmac_sha256(secret, &msg)
}

fn derive_device_key(secret: &[u8], host_id: &str, device_id: &str) -> [u8; 32] {
    let mut msg = Vec::with_capacity(24 + host_id.len() + device_id.len());
    msg.extend_from_slice(b"morino-relay-v1:device:");
    msg.extend_from_slice(host_id.as_bytes());
    msg.push(b':');
    msg.extend_from_slice(device_id.as_bytes());
    hmac_sha256(secret, &msg)
}

fn derive_pair_key(secret: &[u8], host_id: &str, session_id: &str) -> [u8; 32] {
    let mut msg = Vec::with_capacity(22 + host_id.len() + session_id.len());
    msg.extend_from_slice(b"morino-relay-v1:pair:");
    msg.extend_from_slice(host_id.as_bytes());
    msg.push(b':');
    msg.extend_from_slice(session_id.as_bytes());
    hmac_sha256(secret, &msg)
}

fn is_valid_host_id(host_id: &str) -> bool {
    host_id.len() == 64
        && host_id
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

fn is_valid_identifier(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 64
        && !value.contains("..")
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

fn is_valid_nonce(nonce: &str) -> bool {
    nonce.len() >= 16 && nonce.len() <= 64 && nonce.bytes().all(|b| b.is_ascii_hexdigit())
}

pub fn verify_authorization(
    secret: &[u8],
    header: &str,
    expected_role: RelayRole,
    now_unix: u64,
) -> Result<RelayClaims, &'static str> {
    if secret.is_empty() {
        return Err("relay secret not configured");
    }
    let trimmed = header.trim();
    if trimmed.len() > MAX_HEADER_BYTES {
        return Err("authorization header too large");
    }
    let token = trimmed
        .strip_prefix(AUTHORIZATION_SCHEME)
        .and_then(|rest| rest.strip_prefix(' '))
        .ok_or("missing MorinoRelayV1 scheme")?
        .trim();
    let (payload_b64, mac_b64) = token.split_once('.').ok_or("malformed token")?;
    if payload_b64.is_empty() || mac_b64.is_empty() || mac_b64.contains('.') {
        return Err("malformed token");
    }
    let payload_bytes = URL_SAFE_NO_PAD
        .decode(payload_b64)
        .map_err(|_| "invalid claims encoding")?;
    let mac_bytes = URL_SAFE_NO_PAD
        .decode(mac_b64)
        .map_err(|_| "invalid signature encoding")?;
    let provided_mac: [u8; 32] = mac_bytes
        .try_into()
        .map_err(|_| "invalid signature length")?;
    let claims: RelayClaims =
        serde_json::from_slice(&payload_bytes).map_err(|_| "invalid claims JSON")?;

    if claims.v != PROTOCOL_VERSION {
        return Err("unsupported auth version");
    }
    if claims.role != expected_role {
        return Err("role mismatch");
    }
    if !is_valid_host_id(&claims.host_id) {
        return Err("invalid host_id");
    }
    if !is_valid_nonce(&claims.nonce) {
        return Err("invalid nonce");
    }
    if claims.exp <= claims.iat {
        return Err("invalid expiry");
    }
    let max_ttl = match claims.role {
        RelayRole::Host | RelayRole::Client => MAX_HOST_CLIENT_TTL_SECS,
        RelayRole::Pair => MAX_PAIR_TTL_SECS,
    };
    if claims.exp.saturating_sub(claims.iat) > max_ttl {
        return Err("token ttl exceeds limit");
    }
    if claims.iat > now_unix.saturating_add(MAX_CLOCK_SKEW_SECS) {
        return Err("token not yet valid");
    }
    if now_unix > claims.exp.saturating_add(MAX_CLOCK_SKEW_SECS) {
        return Err("token expired");
    }

    let key = match claims.role {
        RelayRole::Host => {
            if claims.device_id.is_some() || claims.session_id.is_some() {
                return Err("unexpected host claim fields");
            }
            if let Some(stream_id) = &claims.stream_id {
                if !is_valid_identifier(stream_id) {
                    return Err("invalid stream_id");
                }
            }
            derive_host_key(secret, &claims.host_id)
        }
        RelayRole::Client => {
            if claims.session_id.is_some() || claims.stream_id.is_some() {
                return Err("unexpected client claim fields");
            }
            let device_id = claims.device_id.as_deref().ok_or("missing device_id")?;
            if !is_valid_identifier(device_id) {
                return Err("invalid device_id");
            }
            derive_device_key(secret, &claims.host_id, device_id)
        }
        RelayRole::Pair => {
            if claims.device_id.is_some() || claims.stream_id.is_some() {
                return Err("unexpected pair claim fields");
            }
            let session_id = claims.session_id.as_deref().ok_or("missing session_id")?;
            if !is_valid_identifier(session_id) {
                return Err("invalid session_id");
            }
            derive_pair_key(secret, &claims.host_id, session_id)
        }
    };

    let expected_mac = hmac_sha256(&key, payload_b64.as_bytes());
    if !bool::from(expected_mac.ct_eq(&provided_mac)) {
        return Err("invalid signature");
    }
    Ok(claims)
}
