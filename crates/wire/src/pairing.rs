//! Wire protocol, pairing URI codec, multi-transport catalog, and discovery beacon.
//!
//! Pairing sessions are short-lived and memory-only on the daemon. Host-side
//! management operations require an authenticated local Unix lane or an
//! already-paired mTLS device (`can_manage_pairing`). Device route sync and
//! observe require an authenticated paired mTLS device.
use serde::{Deserialize, Serialize};

use crate::ids::WireServiceId;

pub const OPERATION_PAIRING_BEGIN: &str = "host.pairing_begin";
pub const OPERATION_PAIRING_STATUS: &str = "host.pairing_status";
pub const OPERATION_PAIRING_DECIDE: &str = "host.pairing_decide";
pub const OPERATION_PAIRING_CANCEL: &str = "host.pairing_cancel";
pub const OPERATION_PAIRING_REVOKE: &str = "host.pairing_revoke";

pub const OPERATION_TRANSPORTS_GET: &str = "host.transports_get";
pub const OPERATION_TRANSPORT_DIRECT_SET: &str = "host.transport_direct_set";
pub const OPERATION_TRANSPORT_UPSERT: &str = "host.transport_upsert";
pub const OPERATION_TRANSPORT_UPDATE: &str = "host.transport_update";
pub const OPERATION_TRANSPORT_REMOVE: &str = "host.transport_remove";
pub const OPERATION_DEVICE_ROUTES_GET: &str = "host.device_routes_get";
pub const OPERATION_DEVICE_ROUTES_OBSERVE: &str = "host.device_routes_observe";

pub const PAIR_URI_PREFIX: &str = "morino-pair://v1?";
pub const PAIRING_DISCOVERY_PORT: u16 = 47878;
pub const PAIRING_DISCOVERY_PROBE: &[u8] = b"MORINO_PAIR_DISCOVER_V1";
pub const PAIRING_DEFAULT_PORT: u16 = 47879;
pub const PAIRING_MAX_URI_BYTES: usize = 4096;
pub const PAIRING_MAX_EXCHANGE_BYTES: usize = 8192;

fn default_true() -> bool {
    true
}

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
    #[serde(default)]
    pub bootstrap_relays: Vec<String>,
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

/// Supported WAN relay and overlay network providers.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WireRelayProviderKind {
    #[serde(alias = "cloudflare_worker")]
    MorinoRelay,
    Tailscale,
}

/// Enrollment precondition distinguishing implicit self-contained channels
/// from external overlay networks requiring client-side authentication.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum WireRouteEnrollment {
    #[default]
    Implicit,
    UpstreamAuth {
        network_label: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        upstream_url: Option<String>,
    },
}

/// Per-relay warm standby pool policy.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "mode", rename_all = "snake_case")]
pub enum WireStandbyPolicy {
    #[default]
    Auto,
    Disabled,
    Custom {
        cap: u8,
    },
}

/// Provider-specific configuration submitted when adding a host transport entry.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum WireRelayProviderConfig {
    #[serde(alias = "cloudflare_worker")]
    MorinoRelay {
        url: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        public_url: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        secret: Option<String>,
        #[serde(default = "default_true")]
        allow_p2p: bool,
    },
    Tailscale {
        hostname: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        tailnet_id: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        auth_key: Option<String>,
    },
}

/// Live relay connection status reported by the host daemon.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum WireRelayStatus {
    #[default]
    Disabled,
    Connecting,
    NeedsAuth {
        auth_url: String,
    },
    Connected {
        endpoint_summary: String,
    },
    Reconnecting {
        attempt: u32,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        last_error: Option<String>,
    },
    Error {
        message: String,
    },
}

/// Direct (LAN / TCP / QUIC) listener and discovery snapshot.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct WireDirectTransportSnapshot {
    pub enabled: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub listening_port: Option<u16>,
    #[serde(default)]
    pub endpoints: Vec<String>,
    #[serde(default)]
    pub advertise_hosts: Vec<String>,
    #[serde(default)]
    pub managed_by_env: bool,
    #[serde(default)]
    pub discovery_active: bool,
    #[serde(default)]
    pub discovery_mdns: bool,
    #[serde(default)]
    pub discovery_udp_port: u16,
}

/// Sanitized description of one host transport entry (never exposes secrets).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WireHostTransportEntryStatus {
    pub id: String,
    pub canonical_key_short: String,
    pub label: String,
    pub provider: WireRelayProviderKind,
    pub enabled: bool,
    pub allow_p2p: bool,
    pub priority: u16,
    pub standby_policy: WireStandbyPolicy,
    pub standby_cap: u8,
    pub managed_by_env: bool,
    pub secret_configured: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub public_url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hostname: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tailnet_id: Option<String>,
    #[serde(default)]
    pub needs_host_auth: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub host_auth_url: Option<String>,
    pub enrollment: WireRouteEnrollment,
    pub status: WireRelayStatus,
}

/// Complete sanitized host transport catalog returned by `host.transports_get`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WireHostTransportsSnapshot {
    pub schema: u32,
    pub route_revision: u64,
    pub direct: WireDirectTransportSnapshot,
    #[serde(default)]
    pub transports: Vec<WireHostTransportEntryStatus>,
    #[serde(default)]
    pub paired_device_count: u32,
}

/// Request payload for `host.transport_direct_set`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WireTransportDirectSet {
    pub schema: u32,
    pub service: WireServiceId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub enabled: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub advertise_hosts: Option<Vec<String>>,
}

/// Request payload for `host.transport_upsert`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WireTransportUpsert {
    pub schema: u32,
    pub service: WireServiceId,
    pub label: String,
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub priority: Option<u16>,
    #[serde(default)]
    pub standby_policy: WireStandbyPolicy,
    pub config: WireRelayProviderConfig,
}

/// Reply payload for `host.transport_upsert`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WireTransportUpsertResult {
    pub schema: u32,
    pub endpoint_id: String,
    pub reused: bool,
    pub transports: WireHostTransportsSnapshot,
}

/// Request payload for `host.transport_update`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WireTransportUpdate {
    pub schema: u32,
    pub service: WireServiceId,
    pub endpoint_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub enabled: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub priority: Option<u16>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub allow_p2p: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub standby_policy: Option<WireStandbyPolicy>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub public_url: Option<String>,
}

/// Request payload for `host.transport_remove`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WireTransportRemove {
    pub schema: u32,
    pub service: WireServiceId,
    pub endpoint_id: String,
}

/// Direct TCP/QUIC route advertised in a device route bundle.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WireDirectRoute {
    #[serde(default)]
    pub endpoints: Vec<String>,
    pub port: u16,
}

/// Provider-specific target inside a [`WireRelayGrant`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum WireRelayGrantTarget {
    #[serde(alias = "cloudflare_worker")]
    MorinoRelay {
        url: String,
        host_id: String,
        device_id: String,
        device_relay_key_b64: String,
        #[serde(default = "default_true")]
        allow_p2p: bool,
    },
    Tailscale {
        target: String,
        port: u16,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        tailnet_id: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        enrollment_url: Option<String>,
    },
}

/// Long-lived per-device relay grant returned on pairing approval and route broadcasts.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WireRelayGrant {
    pub endpoint_id: String,
    pub label: String,
    pub priority: u16,
    #[serde(default)]
    pub enrollment: WireRouteEnrollment,
    pub target: WireRelayGrantTarget,
}

impl WireRelayGrant {
    /// Lift a legacy flat v1 [`WireRelayGrantTarget`] into the v2 grant envelope.
    pub fn from_legacy_target(target: WireRelayGrantTarget) -> Self {
        let label = match &target {
            WireRelayGrantTarget::MorinoRelay { url, .. } => url
                .split_once("://")
                .map(|(_, rest)| rest.split('/').next().unwrap_or(rest))
                .filter(|host| !host.is_empty())
                .unwrap_or("Morino Relay")
                .to_owned(),
            WireRelayGrantTarget::Tailscale { .. } => "Tailscale".to_owned(),
        };
        Self {
            endpoint_id: "relay-primary".to_owned(),
            label,
            priority: 100,
            enrollment: WireRouteEnrollment::Implicit,
            target,
        }
    }
}

#[derive(Deserialize)]
#[serde(untagged)]
enum WireRelayGrantCompat {
    V2(WireRelayGrant),
    Legacy(WireRelayGrantTarget),
}

impl From<WireRelayGrantCompat> for WireRelayGrant {
    fn from(value: WireRelayGrantCompat) -> Self {
        match value {
            WireRelayGrantCompat::V2(grant) => grant,
            WireRelayGrantCompat::Legacy(target) => Self::from_legacy_target(target),
        }
    }
}

/// Deserialize an optional relay grant accepting both v2 [`WireRelayGrant`]
/// and legacy flat v1 [`WireRelayGrantTarget`] objects.
pub fn deserialize_legacy_relay_grant_opt<'de, D>(
    deserializer: D,
) -> Result<Option<WireRelayGrant>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    Option::<WireRelayGrantCompat>::deserialize(deserializer)
        .map(|opt| opt.map(WireRelayGrant::from))
}

/// Full signed/derived route bundle delivered to one paired device.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WireDeviceRouteBundle {
    pub schema: u32,
    pub device_id: String,
    pub route_revision: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub direct: Option<WireDirectRoute>,
    #[serde(default)]
    pub relays: Vec<WireRelayGrant>,
}

/// Request payload for `host.device_routes_get`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WireDeviceRoutesGet {
    pub schema: u32,
    pub service: WireServiceId,
}

/// Request payload for `host.device_routes_observe`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WireDeviceRoutesObserve {
    pub schema: u32,
    pub service: WireServiceId,
    pub subscription: u64,
}

/// Pairing status snapshot (identity & active session only; no transport slot).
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

/// Relay endpoint metadata embedded in a pairing URI (`morino-pair://v1?...`).
///
/// For `MorinoRelay`, `host_id` may be omitted to keep QR codes compact; peers
/// derive it by stripping the `sha256:` prefix from `PairingPayload.pin`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum WirePairingRelay {
    #[serde(alias = "cloudflare_worker")]
    MorinoRelay {
        url: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        host_id: Option<String>,
        pair_token: String,
    },
    Tailscale {
        target: String,
        port: u16,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        tailnet_id: Option<String>,
    },
}

impl WirePairingRelay {
    pub fn resolved_host_id<'a>(&'a self, pin: &'a str) -> Option<&'a str> {
        match self {
            Self::MorinoRelay { host_id, .. } => {
                if let Some(id) = host_id.as_deref() {
                    Some(id)
                } else {
                    pin.strip_prefix("sha256:").or(Some(pin))
                }
            }
            Self::Tailscale { .. } => None,
        }
    }

    pub fn validate_with_pin(&self, pin: &str) -> Result<(), String> {
        match self {
            Self::MorinoRelay {
                url,
                host_id,
                pair_token,
            } => {
                validate_relay_url(url)?;
                let effective = host_id
                    .as_deref()
                    .unwrap_or_else(|| pin.strip_prefix("sha256:").unwrap_or(pin));
                if effective.len() != 64 || !effective.bytes().all(|b| b.is_ascii_hexdigit()) {
                    return Err("Pairing link relay host_id is invalid".into());
                }
                if pair_token.trim().is_empty() || pair_token.chars().any(char::is_control) {
                    return Err("Pairing link relay token is invalid".into());
                }
                Ok(())
            }
            Self::Tailscale {
                target,
                port,
                tailnet_id,
            } => {
                if target.trim().is_empty() || target.chars().any(char::is_control) || *port == 0 {
                    return Err("Pairing link Tailscale target is invalid".into());
                }
                if let Some(id) = tailnet_id
                    && (id.trim().is_empty() || id.chars().any(char::is_control))
                {
                    return Err("Pairing link Tailscale tailnet_id is invalid".into());
                }
                Ok(())
            }
        }
    }
}

fn validate_relay_url(raw: &str) -> Result<(), String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > 512 || trimmed.chars().any(char::is_control) {
        return Err("Relay URL is invalid".into());
    }
    let Some((scheme, rest)) = trimmed.split_once("://") else {
        return Err("Relay URL must include scheme".into());
    };
    let lower = scheme.to_ascii_lowercase();
    if matches!(lower.as_str(), "https" | "wss") {
        return Ok(());
    }
    if matches!(lower.as_str(), "http" | "ws") {
        let authority = rest.split('/').next().unwrap_or_default();
        let host = if let Some(inner) = authority.strip_prefix('[') {
            inner.split_once(']').map(|(h, _)| h).unwrap_or_default()
        } else {
            authority.split(':').next().unwrap_or_default()
        };
        if host.eq_ignore_ascii_case("localhost") || host == "127.0.0.1" || host == "::1" {
            return Ok(());
        }
    }
    Err("Relay URL must use https:// or wss://".into())
}

/// Shareable pairing URI payload (`morino-pair://v1?<base64url-json>`).
/// Contains only non-long-term secrets: a single-use token/code and the server SPKI pin.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PairingPayload {
    pub v: u8,
    pub name: String,
    #[serde(default)]
    pub endpoints: Vec<String>,
    #[serde(default)]
    pub port: u16,
    pub pin: String,
    pub token: String,
    pub code: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub relays: Vec<WirePairingRelay>,
    /// Legacy singular relay field accepted on decode and folded into `relays`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub relay: Option<WirePairingRelay>,
}

impl PairingPayload {
    pub fn effective_relays(&self) -> Vec<WirePairingRelay> {
        let mut out = self.relays.clone();
        if let Some(legacy) = &self.relay
            && !out.contains(legacy)
        {
            out.push(legacy.clone());
        }
        out
    }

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
        let mut payload: Self =
            serde_json::from_slice(&bytes).map_err(|_| "Pairing link payload is invalid")?;
        if payload.v != 1 {
            return Err("Unsupported pairing link version".into());
        }
        if let Some(legacy) = payload.relay.take()
            && !payload.relays.contains(&legacy)
        {
            payload.relays.push(legacy);
        }
        for relay in &payload.relays {
            relay.validate_with_pin(&payload.pin)?;
        }
        let has_relays = !payload.relays.is_empty();
        if payload.port == 0 && !has_relays {
            return Err("Pairing link port is invalid".into());
        }
        if (payload.endpoints.is_empty() && !has_relays)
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

/// Non-secret UDP discovery reply emitted whenever direct transport is enabled.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PairingDiscoveryBeacon {
    pub host_name: String,
    pub endpoints: Vec<String>,
    pub port: u16,
    pub pin: String,
    #[serde(default)]
    pub pairing_active: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub backend_id_short: Option<String>,
}

/// First JSON message sent by the pairing client over `morino-pair/1`.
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

/// Reply JSON message sent by the host over `morino-pair/1`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case", deny_unknown_fields)]
pub enum PairWireResponse {
    Approved {
        device_id: String,
        host_name: String,
        backend_id: String,
        server_pin: String,
        client_cert_der_b64: String,
        #[serde(default)]
        endpoints: Vec<String>,
        #[serde(default)]
        port: u16,
        #[serde(default)]
        route_revision: u64,
        #[serde(default)]
        relays: Vec<WireRelayGrant>,
        #[serde(
            default,
            skip_serializing_if = "Option::is_none",
            deserialize_with = "deserialize_legacy_relay_grant_opt"
        )]
        relay: Option<WireRelayGrant>,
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
    fn pairing_uri_round_trips_multi_relay_and_folds_legacy_relay() {
        let pin = format!("sha256:{}", "ab".repeat(32));
        let payload = PairingPayload {
            v: 1,
            name: "MacBook Pro".into(),
            endpoints: vec!["127.0.0.1".into(), "192.168.1.42".into()],
            port: 47879,
            pin: pin.clone(),
            token: "0123456789abcdef0123456789abcdef".into(),
            code: "482917".into(),
            relays: vec![WirePairingRelay::MorinoRelay {
                url: "https://relay.example.com".into(),
                host_id: None,
                pair_token: "abc.def".into(),
            }],
            relay: None,
        };
        let uri = payload.encode_uri();
        assert!(uri.starts_with(PAIR_URI_PREFIX));
        let decoded = PairingPayload::decode_uri(&uri).expect("valid URI");
        assert_eq!(decoded, payload);
        assert_eq!(
            decoded.relays[0].resolved_host_id(&pin),
            Some("ab".repeat(32).as_str())
        );

        let legacy = PairingPayload {
            endpoints: Vec::new(),
            port: 0,
            relays: Vec::new(),
            relay: Some(WirePairingRelay::MorinoRelay {
                url: "https://relay.example.com".into(),
                host_id: Some("ab".repeat(32)),
                pair_token: "abc.def".into(),
            }),
            ..payload.clone()
        };
        let decoded_legacy =
            PairingPayload::decode_uri(&legacy.encode_uri()).expect("legacy relay");
        assert!(decoded_legacy.relay.is_none());
        assert_eq!(decoded_legacy.relays.len(), 1);

        let bad_relay = PairingPayload {
            endpoints: Vec::new(),
            port: 0,
            relays: vec![WirePairingRelay::MorinoRelay {
                url: "http://evil.example.com".into(),
                host_id: None,
                pair_token: "abc.def".into(),
            }],
            relay: None,
            ..payload
        };
        assert!(PairingPayload::decode_uri(&bad_relay.encode_uri()).is_err());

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

    #[test]
    fn route_bundle_and_transports_snapshot_round_trip() {
        let bundle = WireDeviceRouteBundle {
            schema: crate::WIRE_SCHEMA_VERSION,
            device_id: "dev-123".into(),
            route_revision: 4,
            direct: Some(WireDirectRoute {
                endpoints: vec!["192.168.1.10".into()],
                port: 47879,
            }),
            relays: vec![
                WireRelayGrant {
                    endpoint_id: "relay-1".into(),
                    label: "Tokyo VPS".into(),
                    priority: 10,
                    enrollment: WireRouteEnrollment::Implicit,
                    target: WireRelayGrantTarget::MorinoRelay {
                        url: "https://relay.example.com".into(),
                        host_id: "ab".repeat(32),
                        device_id: "dev-123".into(),
                        device_relay_key_b64: "a2V5".into(),
                        allow_p2p: false,
                    },
                },
                WireRelayGrant {
                    endpoint_id: "ts-1".into(),
                    label: "Tailscale".into(),
                    priority: 5,
                    enrollment: WireRouteEnrollment::UpstreamAuth {
                        network_label: "Tailscale".into(),
                        upstream_url: Some("https://login.tailscale.com".into()),
                    },
                    target: WireRelayGrantTarget::Tailscale {
                        target: "mac-studio.example.ts.net".into(),
                        port: 47879,
                        tailnet_id: Some("example.ts.net".into()),
                        enrollment_url: Some("https://login.tailscale.com".into()),
                    },
                },
            ],
        };
        let decoded: WireDeviceRouteBundle =
            serde_json::from_value(serde_json::to_value(&bundle).unwrap()).unwrap();
        assert_eq!(decoded, bundle);

        let status: WirePairingStatus = serde_json::from_value(serde_json::json!({
            "schema": crate::WIRE_SCHEMA_VERSION,
            "active": null,
            "pending": null,
            "devices": []
        }))
        .unwrap();
        assert!(status.devices.is_empty());
    }

    #[test]
    fn approved_response_accepts_legacy_flat_relay_grants() {
        let host_id = "ab".repeat(32);
        let cf_raw = serde_json::json!({
            "status": "approved",
            "device_id": "dev-123",
            "host_name": "mini-texas.local",
            "backend_id": "local-1",
            "server_pin": format!("sha256:{host_id}"),
            "client_cert_der_b64": "AQID",
            "relay": {
                "kind": "cloudflare_worker",
                "url": "https://relay.morino.app",
                "host_id": host_id,
                "device_id": "dev-123",
                "device_relay_key_b64": "a2V5"
            }
        });
        let decoded: PairWireResponse = serde_json::from_value(cf_raw).unwrap();
        let PairWireResponse::Approved { relay, relays, .. } = decoded else {
            panic!("expected approved response");
        };
        assert!(relays.is_empty());
        let grant = relay.expect("expected legacy cloudflare relay grant");
        assert_eq!(grant.endpoint_id, "relay-primary");
        assert_eq!(grant.label, "relay.morino.app");
        assert_eq!(grant.priority, 100);
        assert!(matches!(
            grant.target,
            WireRelayGrantTarget::MorinoRelay {
                allow_p2p: true,
                ..
            }
        ));

        let ts_raw = serde_json::json!({
            "status": "approved",
            "device_id": "dev-456",
            "host_name": "mac-studio",
            "backend_id": "local-2",
            "server_pin": format!("sha256:{}", "cd".repeat(32)),
            "client_cert_der_b64": "AQID",
            "relay": {
                "kind": "tailscale",
                "target": "mac-studio.example.ts.net",
                "port": 47879
            }
        });
        let decoded_ts: PairWireResponse = serde_json::from_value(ts_raw).unwrap();
        let PairWireResponse::Approved { relay, .. } = decoded_ts else {
            panic!("expected approved response");
        };
        let ts_grant = relay.expect("expected legacy tailscale relay grant");
        assert_eq!(ts_grant.endpoint_id, "relay-primary");
        assert_eq!(ts_grant.label, "Tailscale");
        assert_eq!(ts_grant.priority, 100);
        assert!(matches!(
            ts_grant.target,
            WireRelayGrantTarget::Tailscale { port: 47879, .. }
        ));
    }
}
