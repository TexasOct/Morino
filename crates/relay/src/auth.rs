//! `MorinoRelayV1` three-role domain-separated HMAC-SHA256 authentication.
//!
//! A single user-supplied `RELAY_SECRET` configured on the relay Worker and the
//! daemon derives independent subkeys for each role and identity:
//! - `host`:   `HMAC-SHA256(secret, "morino-relay-v1:host:" || host_id)`
//! - `client`: `HMAC-SHA256(secret, "morino-relay-v1:device:" || host_id || ":" || device_id)`
//! - `pair`:   `HMAC-SHA256(secret, "morino-relay-v1:pair:" || host_id || ":" || session_id)`
//!
//! Authorization travels exclusively in the HTTP `Authorization` header as:
//! `MorinoRelayV1 <base64url(claims_json)>.<base64url(mac)>`
use std::{
    fmt, io,
    time::{SystemTime, UNIX_EPOCH},
};

use base64::{
    Engine as _,
    engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD},
};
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
pub const DEFAULT_TOKEN_TTL_SECS: u64 = 60;
pub const MAX_HEADER_BYTES: usize = 2048;

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RelayRole {
    Host,
    Client,
    Pair,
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

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum AuthError {
    Malformed(&'static str),
    UnsupportedVersion,
    RoleMismatch,
    Expired,
    NotYetValid,
    InvalidSignature,
}

impl fmt::Display for AuthError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Malformed(msg) => write!(f, "malformed relay auth: {msg}"),
            Self::UnsupportedVersion => write!(f, "unsupported relay auth version"),
            Self::RoleMismatch => write!(f, "relay auth role mismatch"),
            Self::Expired => write!(f, "relay auth token expired"),
            Self::NotYetValid => write!(f, "relay auth token not yet valid"),
            Self::InvalidSignature => write!(f, "invalid relay auth signature"),
        }
    }
}

impl std::error::Error for AuthError {}

pub fn unix_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

pub fn random_nonce_hex() -> io::Result<String> {
    let mut bytes = [0u8; 16];
    getrandom::fill(&mut bytes).map_err(|e| io::Error::other(e.to_string()))?;
    Ok(hex_encode(&bytes))
}

pub fn hex_encode(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0f) as usize] as char);
    }
    out
}

/// Normalize a server SPKI pin (`sha256:<64hex>` or `<64hex>`) into lowercase 64-char hex.
pub fn normalize_host_id(pin_or_hex: &str) -> io::Result<String> {
    let trimmed = pin_or_hex.trim();
    let hex = trimmed.strip_prefix("sha256:").unwrap_or(trimmed);
    if hex.len() != 64 || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "host_id must be 64 hexadecimal characters",
        ));
    }
    Ok(hex.to_ascii_lowercase())
}

fn validate_identifier(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 64
        && !value.contains("..")
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

fn validate_nonce(nonce: &str) -> bool {
    nonce.len() >= 16 && nonce.len() <= 64 && nonce.bytes().all(|b| b.is_ascii_hexdigit())
}

fn hmac_sha256(key: &[u8], message: &[u8]) -> [u8; 32] {
    let mut mac = HmacSha256::new_from_slice(key).expect("HMAC accepts any key length");
    mac.update(message);
    let result = mac.finalize().into_bytes();
    let mut out = [0u8; 32];
    out.copy_from_slice(&result);
    out
}

pub fn derive_host_key(secret: &[u8], host_id: &str) -> [u8; 32] {
    let mut msg = Vec::with_capacity(21 + host_id.len());
    msg.extend_from_slice(b"morino-relay-v1:host:");
    msg.extend_from_slice(host_id.as_bytes());
    hmac_sha256(secret, &msg)
}

pub fn derive_device_key(secret: &[u8], host_id: &str, device_id: &str) -> [u8; 32] {
    let mut msg = Vec::with_capacity(24 + host_id.len() + device_id.len());
    msg.extend_from_slice(b"morino-relay-v1:device:");
    msg.extend_from_slice(host_id.as_bytes());
    msg.push(b':');
    msg.extend_from_slice(device_id.as_bytes());
    hmac_sha256(secret, &msg)
}

pub fn derive_pair_key(secret: &[u8], host_id: &str, session_id: &str) -> [u8; 32] {
    let mut msg = Vec::with_capacity(22 + host_id.len() + session_id.len());
    msg.extend_from_slice(b"morino-relay-v1:pair:");
    msg.extend_from_slice(host_id.as_bytes());
    msg.push(b':');
    msg.extend_from_slice(session_id.as_bytes());
    hmac_sha256(secret, &msg)
}

pub fn encode_token(key: &[u8; 32], claims: &RelayClaims) -> String {
    let payload_json = serde_json::to_vec(claims).expect("RelayClaims serialization cannot fail");
    let payload_b64 = URL_SAFE_NO_PAD.encode(&payload_json);
    let mac = hmac_sha256(key, payload_b64.as_bytes());
    let mac_b64 = URL_SAFE_NO_PAD.encode(mac);
    format!("{payload_b64}.{mac_b64}")
}

pub fn sign_authorization(key: &[u8; 32], claims: &RelayClaims) -> String {
    format!("{AUTHORIZATION_SCHEME} {}", encode_token(key, claims))
}

pub fn generate_relay_secret() -> io::Result<String> {
    let mut bytes = [0u8; 32];
    getrandom::fill(&mut bytes).map_err(|e| io::Error::other(e.to_string()))?;
    Ok(STANDARD.encode(bytes))
}

pub fn sign_host_control_header(secret: &[u8], host_id: &str) -> io::Result<String> {
    let host_id = normalize_host_id(host_id)?;
    let now = unix_now();
    let claims = RelayClaims {
        v: PROTOCOL_VERSION,
        role: RelayRole::Host,
        host_id: host_id.clone(),
        device_id: None,
        session_id: None,
        stream_id: None,
        iat: now,
        exp: now + DEFAULT_TOKEN_TTL_SECS,
        nonce: random_nonce_hex()?,
    };
    let key = derive_host_key(secret, &host_id);
    Ok(sign_authorization(&key, &claims))
}

pub fn sign_host_standby_header(secret: &[u8], host_id: &str) -> io::Result<String> {
    sign_host_control_header(secret, host_id)
}

pub fn sign_host_stream_header(
    secret: &[u8],
    host_id: &str,
    stream_id: &str,
) -> io::Result<String> {
    let host_id = normalize_host_id(host_id)?;
    if !validate_identifier(stream_id) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "invalid relay stream_id",
        ));
    }
    let now = unix_now();
    let claims = RelayClaims {
        v: PROTOCOL_VERSION,
        role: RelayRole::Host,
        host_id: host_id.clone(),
        device_id: None,
        session_id: None,
        stream_id: Some(stream_id.to_owned()),
        iat: now,
        exp: now + DEFAULT_TOKEN_TTL_SECS,
        nonce: random_nonce_hex()?,
    };
    let key = derive_host_key(secret, &host_id);
    Ok(sign_authorization(&key, &claims))
}

pub fn sign_client_connect_header(
    device_key: &[u8; 32],
    host_id: &str,
    device_id: &str,
) -> io::Result<String> {
    let host_id = normalize_host_id(host_id)?;
    if !validate_identifier(device_id) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "invalid relay device_id",
        ));
    }
    let now = unix_now();
    let claims = RelayClaims {
        v: PROTOCOL_VERSION,
        role: RelayRole::Client,
        host_id,
        device_id: Some(device_id.to_owned()),
        session_id: None,
        stream_id: None,
        iat: now,
        exp: now + DEFAULT_TOKEN_TTL_SECS,
        nonce: random_nonce_hex()?,
    };
    Ok(sign_authorization(device_key, &claims))
}

pub fn sign_pair_token(
    secret: &[u8],
    host_id: &str,
    session_id: &str,
    ttl_secs: u64,
) -> io::Result<String> {
    let host_id = normalize_host_id(host_id)?;
    if !validate_identifier(session_id) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "invalid pairing session_id",
        ));
    }
    let clamped_ttl = ttl_secs.clamp(1, MAX_PAIR_TTL_SECS);
    let now = unix_now();
    let claims = RelayClaims {
        v: PROTOCOL_VERSION,
        role: RelayRole::Pair,
        host_id: host_id.clone(),
        device_id: None,
        session_id: Some(session_id.to_owned()),
        stream_id: None,
        iat: now,
        exp: now + clamped_ttl,
        nonce: random_nonce_hex()?,
    };
    let key = derive_pair_key(secret, &host_id, session_id);
    Ok(encode_token(&key, &claims))
}

pub fn decode_device_key_b64(encoded: &str) -> io::Result<[u8; 32]> {
    let bytes = URL_SAFE_NO_PAD
        .decode(encoded.trim())
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "invalid device relay key"))?;
    let key: [u8; 32] = bytes.try_into().map_err(|_| {
        io::Error::new(
            io::ErrorKind::InvalidData,
            "device relay key must be 32 bytes",
        )
    })?;
    Ok(key)
}

pub fn encode_device_key_b64(key: &[u8; 32]) -> String {
    URL_SAFE_NO_PAD.encode(key)
}

/// Verify an `Authorization: MorinoRelayV1 <payload>.<mac>` header against `secret`.
pub fn verify_authorization(
    secret: &[u8],
    header: &str,
    expected_role: RelayRole,
    now_unix: u64,
) -> Result<RelayClaims, AuthError> {
    if secret.is_empty() {
        return Err(AuthError::InvalidSignature);
    }
    let trimmed = header.trim();
    if trimmed.len() > MAX_HEADER_BYTES {
        return Err(AuthError::Malformed("header too large"));
    }
    let token = trimmed
        .strip_prefix(AUTHORIZATION_SCHEME)
        .and_then(|rest| rest.strip_prefix(' '))
        .ok_or(AuthError::Malformed("missing MorinoRelayV1 scheme"))?
        .trim();
    verify_token(secret, token, expected_role, now_unix)
}

/// Verify a bare `<payload>.<mac>` token against `secret`.
pub fn verify_token(
    secret: &[u8],
    token: &str,
    expected_role: RelayRole,
    now_unix: u64,
) -> Result<RelayClaims, AuthError> {
    if secret.is_empty() {
        return Err(AuthError::InvalidSignature);
    }
    let (payload_b64, mac_b64) = token
        .split_once('.')
        .ok_or(AuthError::Malformed("missing dot separator"))?;
    if payload_b64.is_empty() || mac_b64.is_empty() || mac_b64.contains('.') {
        return Err(AuthError::Malformed("invalid token segments"));
    }
    let payload_bytes = URL_SAFE_NO_PAD
        .decode(payload_b64)
        .map_err(|_| AuthError::Malformed("invalid claims base64url"))?;
    let provided_mac_bytes = URL_SAFE_NO_PAD
        .decode(mac_b64)
        .map_err(|_| AuthError::Malformed("invalid mac base64url"))?;
    let provided_mac: [u8; 32] = provided_mac_bytes
        .try_into()
        .map_err(|_| AuthError::Malformed("mac must be 32 bytes"))?;
    let claims: RelayClaims =
        serde_json::from_slice(&payload_bytes).map_err(|_| AuthError::Malformed("invalid JSON"))?;
    if claims.v != PROTOCOL_VERSION {
        return Err(AuthError::UnsupportedVersion);
    }
    if claims.role != expected_role {
        return Err(AuthError::RoleMismatch);
    }
    if normalize_host_id(&claims.host_id).is_err()
        || claims.host_id != claims.host_id.to_ascii_lowercase()
    {
        return Err(AuthError::Malformed("invalid host_id"));
    }
    if !validate_nonce(&claims.nonce) {
        return Err(AuthError::Malformed("invalid nonce"));
    }
    if claims.exp <= claims.iat {
        return Err(AuthError::Malformed("exp must exceed iat"));
    }
    let max_ttl = match claims.role {
        RelayRole::Host | RelayRole::Client => MAX_HOST_CLIENT_TTL_SECS,
        RelayRole::Pair => MAX_PAIR_TTL_SECS,
    };
    if claims.exp.saturating_sub(claims.iat) > max_ttl {
        return Err(AuthError::Malformed("token ttl exceeds limit"));
    }
    if claims.iat > now_unix.saturating_add(MAX_CLOCK_SKEW_SECS) {
        return Err(AuthError::NotYetValid);
    }
    if now_unix > claims.exp.saturating_add(MAX_CLOCK_SKEW_SECS) {
        return Err(AuthError::Expired);
    }
    let key = match claims.role {
        RelayRole::Host => {
            if claims.device_id.is_some() || claims.session_id.is_some() {
                return Err(AuthError::Malformed("unexpected host claim fields"));
            }
            if let Some(stream_id) = &claims.stream_id
                && !validate_identifier(stream_id)
            {
                return Err(AuthError::Malformed("invalid stream_id"));
            }
            derive_host_key(secret, &claims.host_id)
        }
        RelayRole::Client => {
            if claims.session_id.is_some() || claims.stream_id.is_some() {
                return Err(AuthError::Malformed("unexpected client claim fields"));
            }
            let device_id = claims
                .device_id
                .as_deref()
                .ok_or(AuthError::Malformed("missing device_id"))?;
            if !validate_identifier(device_id) {
                return Err(AuthError::Malformed("invalid device_id"));
            }
            derive_device_key(secret, &claims.host_id, device_id)
        }
        RelayRole::Pair => {
            if claims.device_id.is_some() || claims.stream_id.is_some() {
                return Err(AuthError::Malformed("unexpected pair claim fields"));
            }
            let session_id = claims
                .session_id
                .as_deref()
                .ok_or(AuthError::Malformed("missing session_id"))?;
            if !validate_identifier(session_id) {
                return Err(AuthError::Malformed("invalid session_id"));
            }
            derive_pair_key(secret, &claims.host_id, session_id)
        }
    };
    let expected_mac = hmac_sha256(&key, payload_b64.as_bytes());
    if !bool::from(expected_mac.ct_eq(&provided_mac)) {
        return Err(AuthError::InvalidSignature);
    }
    Ok(claims)
}
