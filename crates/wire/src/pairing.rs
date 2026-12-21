//! Wire protocol, pairing URI codec, and discovery beacon for remote device pairing.
//!
//! Pairing sessions are short-lived and memory-only on the daemon. Host-side
//! management operations require an authenticated local Unix lane or an
//! already-paired mTLS device (`can_manage_pairing`).
use serde::{Deserialize, Serialize};

use crate::ids::WireServiceId;

pub const OPERATION_PAIRING_BEGIN: &str = "host.pairing_begin";
pub const OPERATION_PAIRING_STATUS: &str = "host.pairing_status";
pub const OPERATION_PAIRING_DECIDE: &str = "host.pairing_decide";
pub const OPERATION_PAIRING_CANCEL: &str = "host.pairing_cancel";
pub const OPERATION_PAIRING_REVOKE: &str = "host.pairing_revoke";

pub const PAIR_URI_PREFIX: &str = "morino-pair://v1?";
pub const PAIRING_DISCOVERY_PORT: u16 = 47878;
pub const PAIRING_DISCOVERY_PROBE: &[u8] = b"MORINO_PAIR_DISCOVER_V1";
pub const PAIRING_DEFAULT_PORT: u16 = 47879;
pub const PAIRING_MAX_URI_BYTES: usize = 4096;
pub const PAIRING_MAX_EXCHANGE_BYTES: usize = 8192;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WirePairingServiceRequest {
    pub schema: u32,
    pub service: WireServiceId,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WirePairingSession {
    pub schema: u32,
    pub session_id: String,
    pub code: String,
    pub pair_uri: String,
    pub port: u16,
    pub endpoints: Vec<String>,
    pub pin: String,
    pub host_name: String,
    pub expires_in_secs: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WirePendingPair {
    pub request_id: String,
    pub device_name: String,
    pub verification_code: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WirePairedDevice {
    pub device_id: String,
    pub device_name: String,
    pub fingerprint: String,
    pub paired_at_unix: u64,
    pub connected: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WirePairingStatus {
    pub schema: u32,
    pub active: Option<WirePairingSession>,
    pub pending: Option<WirePendingPair>,
    pub devices: Vec<WirePairedDevice>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WirePairingDecide {
    pub schema: u32,
    pub service: WireServiceId,
    pub request_id: String,
    pub approve: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WirePairingAck {
    pub schema: u32,
    pub ok: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WirePairingRevoke {
    pub schema: u32,
    pub service: WireServiceId,
    pub device_id: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WirePairingRevokeResult {
    pub schema: u32,
    pub revoked: bool,
}

/// Shareable pairing URI payload (`morino-pair://v1?<base64url-json>`).
/// Contains only non-long-term secrets: a single-use token/code and the server SPKI pin.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PairingPayload {
    pub v: u8,
    pub name: String,
    pub endpoints: Vec<String>,
    pub port: u16,
    pub pin: String,
    pub token: String,
    pub code: String,
}

impl PairingPayload {
    pub fn encode_uri(&self) -> String {
        let json = serde_json::to_vec(self).expect("PairingPayload serialization cannot fail");
        format!("{PAIR_URI_PREFIX}{}", base64url_encode(&json))
    }

    pub fn decode_uri(raw: &str) -> Result<Self, String> {
        let trimmed = raw.trim();
        if trimmed.len() > PAIRING_MAX_URI_BYTES {
            return Err("Pairing link is too long".into());
        }
        let encoded = trimmed
            .strip_prefix(PAIR_URI_PREFIX)
            .ok_or_else(|| "Pairing link must start with morino-pair://v1?".to_owned())?;
        if encoded.is_empty() {
            return Err("Pairing link is empty".into());
        }
        let bytes = base64url_decode(encoded)?;
        let payload: Self =
            serde_json::from_slice(&bytes).map_err(|_| "Pairing link payload is invalid")?;
        if payload.v != 1 {
            return Err("Unsupported pairing link version".into());
        }
        if payload.port == 0 {
            return Err("Pairing link port is invalid".into());
        }
        if payload.endpoints.is_empty()
            || payload
                .endpoints
                .iter()
                .any(|ep| ep.trim().is_empty() || ep.chars().any(char::is_control))
        {
            return Err("Pairing link contains invalid host addresses".into());
        }
        if payload.pin.trim().is_empty() || payload.token.trim().is_empty() {
            return Err("Pairing link is missing required verification data".into());
        }
        if payload.code.len() != 6 || !payload.code.bytes().all(|b| b.is_ascii_digit()) {
            return Err("Pairing link verification code is invalid".into());
        }
        Ok(payload)
    }
}

/// Non-secret UDP discovery reply emitted only while a host pairing session is active.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PairingDiscoveryBeacon {
    pub host_name: String,
    pub endpoints: Vec<String>,
    pub port: u16,
    pub pin: String,
}

/// First JSON message sent by the pairing client over `octarium-pair/1`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PairWireRequest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub token: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub code: Option<String>,
    pub device_name: String,
    pub csr_der_b64: String,
}

/// Reply JSON message sent by the host over `octarium-pair/1`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case", deny_unknown_fields)]
pub enum PairWireResponse {
    Approved {
        device_id: String,
        host_name: String,
        backend_id: String,
        server_pin: String,
        client_cert_der_b64: String,
        endpoints: Vec<String>,
        port: u16,
    },
    Rejected {
        reason: String,
    },
}

/// RFC 4648 URL-safe base64 without padding.
pub fn base64url_encode(input: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    let mut i = 0;
    while i + 3 <= input.len() {
        let n = ((input[i] as u32) << 16) | ((input[i + 1] as u32) << 8) | input[i + 2] as u32;
        out.push(TABLE[((n >> 18) & 0x3f) as usize] as char);
        out.push(TABLE[((n >> 12) & 0x3f) as usize] as char);
        out.push(TABLE[((n >> 6) & 0x3f) as usize] as char);
        out.push(TABLE[(n & 0x3f) as usize] as char);
        i += 3;
    }
    let rem = input.len() - i;
    if rem == 1 {
        let n = (input[i] as u32) << 16;
        out.push(TABLE[((n >> 18) & 0x3f) as usize] as char);
        out.push(TABLE[((n >> 12) & 0x3f) as usize] as char);
    } else if rem == 2 {
        let n = ((input[i] as u32) << 16) | ((input[i + 1] as u32) << 8);
        out.push(TABLE[((n >> 18) & 0x3f) as usize] as char);
        out.push(TABLE[((n >> 12) & 0x3f) as usize] as char);
        out.push(TABLE[((n >> 6) & 0x3f) as usize] as char);
    }
    out
}

/// Decode RFC 4648 URL-safe base64 without padding.
pub fn base64url_decode(input: &str) -> Result<Vec<u8>, String> {
    let bytes = input.as_bytes();
    if bytes.len() % 4 == 1 {
        return Err("Invalid base64url length".into());
    }
    let mut out = Vec::with_capacity(bytes.len() * 3 / 4);
    let mut i = 0;
    while i < bytes.len() {
        let rem = bytes.len() - i;
        let a = b64_val(bytes[i])?;
        let b = b64_val(bytes[i + 1])?;
        out.push((a << 2) | (b >> 4));
        if rem >= 3 {
            let c = b64_val(bytes[i + 2])?;
            out.push(((b & 0x0f) << 4) | (c >> 2));
            if rem >= 4 {
                let d = b64_val(bytes[i + 3])?;
                out.push(((c & 0x03) << 6) | d);
            }
        }
        i += 4;
    }
    Ok(out)
}

fn b64_val(byte: u8) -> Result<u8, String> {
    match byte {
        b'A'..=b'Z' => Ok(byte - b'A'),
        b'a'..=b'z' => Ok(byte - b'a' + 26),
        b'0'..=b'9' => Ok(byte - b'0' + 52),
        b'-' => Ok(62),
        b'_' => Ok(63),
        _ => Err("Invalid character in base64url data".into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pairing_uri_round_trips_and_rejects_malformed_inputs() {
        let payload = PairingPayload {
            v: 1,
            name: "MacBook Pro".into(),
            endpoints: vec!["127.0.0.1".into(), "192.168.1.42".into()],
            port: 47879,
            pin: format!("sha256:{}", "ab".repeat(32)),
            token: "0123456789abcdef0123456789abcdef".into(),
            code: "482917".into(),
        };
        let uri = payload.encode_uri();
        assert!(uri.starts_with(PAIR_URI_PREFIX));
        let decoded = PairingPayload::decode_uri(&uri).expect("valid URI");
        assert_eq!(decoded, payload);

        for bad in [
            "",
            "http://127.0.0.1:47879",
            "morino-pair://v2?abc",
            "morino-pair://v1?",
            "morino-pair://v1?!!!",
            "morino-pair://v1?e30",
        ] {
            assert!(PairingPayload::decode_uri(bad).is_err(), "accepted {bad:?}");
        }
    }
}
