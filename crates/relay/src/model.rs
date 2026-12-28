//! Provider-agnostic relay abstraction shared by Morino Relay servers
//! (self-hosted native `morino-relay-server` and Cloudflare Worker) and
//! Tailscale (`UpstreamAuth` overlay network).
use std::{future::Future, io, pin::Pin, sync::Arc, time::Duration};

use morino_transport::remote_tls::{BoxedAsyncStream, RelayConnector, RelayDialPurpose};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tokio::sync::mpsc;

use crate::{
    cloudflare::{CloudflareRelayDialer, CloudflareRelayHost},
    p2p::ClientP2pDialer,
    protocol::{ControlFromHost, P2pCandidatePayload, P2pOfferPayload},
    tailscale::{TailscaleRelayDialer, TailscaleRelayHost},
};

pub const MAX_HOST_TRANSPORTS: usize = 12;
pub const MAX_ACTIVE_RELAYS: usize = 4;

fn default_true() -> bool {
    true
}

/// Supported WAN relay and overlay network backends.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RelayProviderKind {
    #[serde(alias = "cloudflare_worker")]
    MorinoRelay,
    Tailscale,
}

/// Channel enrollment precondition: self-contained implicit credentials vs
/// joining an external virtual network.
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum RouteEnrollment {
    #[default]
    Implicit,
    UpstreamAuth {
        network_label: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        upstream_url: Option<String>,
    },
}

/// Client-side readiness for one route on the current device.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ClientRouteReadiness {
    Ready,
    NeedsUpstreamAuth {
        network_label: String,
        auth_url: String,
    },
    Unavailable {
        reason: String,
    },
}

/// Per-relay warm standby pool sizing policy.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "mode", rename_all = "snake_case")]
pub enum StandbyPolicy {
    #[default]
    Auto,
    Disabled,
    Custom {
        cap: u8,
    },
}

/// Lifecycle state surfaced for UI diagnostics and daemon health checks.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum RelayStatus {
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

/// Host-side relay provider configuration.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum RelayHostConfig {
    #[serde(alias = "cloudflare_worker")]
    MorinoRelay {
        url: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        public_url: Option<String>,
        secret: String,
    },
    Tailscale {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        auth_key: Option<String>,
        hostname: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        tailnet_id: Option<String>,
        state_dir: String,
    },
}

/// Runtime options passed when starting a host-side relay transport.
#[derive(Clone, Copy, Debug)]
pub struct RelayHostStartOptions {
    pub standby_cap: u8,
    pub allow_p2p: bool,
    pub listen_port: Option<u16>,
}

impl Default for RelayHostStartOptions {
    fn default() -> Self {
        Self {
            standby_cap: crate::protocol::DEFAULT_STANDBY_POOL as u8,
            allow_p2p: true,
            listen_port: None,
        }
    }
}

/// Public pairing relay descriptor embedded inside `morino-pair://v1?...`.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum RelayEndpoint {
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

/// Long-lived per-device relay credential returned on pairing approval or route broadcast.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum RelayClientGrant {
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

/// Validate a stable host transport `endpoint_id` (`1..=48`, ASCII `[a-z0-9_-]`).
pub fn validate_endpoint_id(id: &str) -> io::Result<()> {
    if id.is_empty() || id.len() > 48 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "endpoint_id must be 1..=48 ASCII characters",
        ));
    }
    if !id
        .bytes()
        .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'_' || byte == b'-')
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "endpoint_id may only contain lowercase ASCII letters, digits, '-' and '_'",
        ));
    }
    Ok(())
}

/// Normalize a relay URL for canonical deduplication (trimmed, lowercase scheme/host, no trailing `/`).
pub fn normalize_relay_url(raw: &str) -> io::Result<String> {
    let trimmed = raw.trim();
    let parsed = url::Url::parse(trimmed).map_err(|_| {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("invalid relay URL: {trimmed}"),
        )
    })?;
    let mut normalized = parsed.to_string();
    while normalized.ends_with('/') {
        normalized.pop();
    }
    Ok(normalized)
}

fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    let mut out = String::with_capacity(64);
    for byte in digest {
        out.push_str(&format!("{byte:02x}"));
    }
    out
}

/// Compute the deterministic deduplication key for a host transport entry.
pub fn compute_canonical_key(config: &RelayHostConfig) -> io::Result<String> {
    match config {
        RelayHostConfig::MorinoRelay {
            url,
            public_url,
            secret,
        } => {
            let norm_url = normalize_relay_url(url)?;
            let effective_public = public_url
                .as_deref()
                .map(str::trim)
                .filter(|value| !value.is_empty())
                .map(normalize_relay_url)
                .transpose()?
                .unwrap_or_else(|| norm_url.clone());
            let secret_hash = sha256_hex(secret.as_bytes());
            let material = format!("morino_relay|{norm_url}|{effective_public}|{secret_hash}");
            Ok(sha256_hex(material.as_bytes()))
        }
        RelayHostConfig::Tailscale {
            hostname,
            tailnet_id,
            ..
        } => {
            let norm_host = hostname.trim().to_ascii_lowercase();
            if norm_host.is_empty() || norm_host.chars().any(char::is_control) {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "Tailscale hostname must not be empty",
                ));
            }
            let norm_tailnet = tailnet_id
                .as_deref()
                .map(|value| value.trim().to_ascii_lowercase())
                .unwrap_or_default();
            let material = format!("tailscale|{norm_host}|{norm_tailnet}");
            Ok(sha256_hex(material.as_bytes()))
        }
    }
}

/// Stream of incoming raw E2EE byte pipes accepted via the relay.
pub struct RelayIncoming {
    rx: mpsc::Receiver<BoxedAsyncStream>,
}

impl RelayIncoming {
    pub(crate) fn new(rx: mpsc::Receiver<BoxedAsyncStream>) -> Self {
        Self { rx }
    }

    pub async fn accept(&mut self) -> Option<BoxedAsyncStream> {
        self.rx.recv().await
    }
}

/// Inbound P2P ICE signaling events delivered over the host control channel.
#[derive(Clone, Debug)]
pub enum P2pHostEvent {
    ServerReady {
        p2p_supported: bool,
        stun_addr: Option<String>,
    },
    Offer(P2pOfferPayload),
    Candidate(P2pCandidatePayload),
}

/// Ownership bundle handed once from [`RelayHostControl`] to the host P2P ICE hub.
pub struct P2pHostSignaling {
    pub relay_url: String,
    pub events: mpsc::Receiver<P2pHostEvent>,
    pub outbound: mpsc::UnboundedSender<ControlFromHost>,
}

/// Host-side control plane owned by the daemon's `remote_tls::Service`.
pub trait RelayHostControl: Send + Sync + 'static {
    fn kind(&self) -> RelayProviderKind;
    fn status(&self) -> RelayStatus;
    fn mint_pairing_endpoint(&self, session_id: &str, ttl_secs: u64) -> io::Result<RelayEndpoint>;
    fn mint_client_grant(&self, device_id: &str) -> io::Result<RelayClientGrant>;
    fn revoke_device(&self, device_id: &str);
    fn take_p2p_signaling(&self) -> Option<P2pHostSignaling> {
        None
    }
}

/// Client-side dialer for establishing a raw byte stream through a relay.
pub trait RelayDialer: Send + Sync + 'static {
    fn kind(&self) -> RelayProviderKind;
    fn enrollment(&self) -> RouteEnrollment {
        RouteEnrollment::Implicit
    }
    fn readiness(&self) -> ClientRouteReadiness {
        ClientRouteReadiness::Ready
    }
    fn dial(
        &self,
        purpose: RelayDialPurpose,
    ) -> Pin<Box<dyn Future<Output = io::Result<BoxedAsyncStream>> + Send + '_>>;
    fn head_start_delay(&self, has_direct_endpoints: bool) -> Duration {
        if has_direct_endpoints {
            Duration::from_millis(300)
        } else {
            Duration::ZERO
        }
    }
}

/// Bridges a provider-agnostic [`RelayDialer`] into `morino-transport`'s Happy Eyeballs racer.
pub struct RelayConnectorAdapter(Arc<dyn RelayDialer>);

impl RelayConnectorAdapter {
    pub fn new(dialer: Arc<dyn RelayDialer>) -> Self {
        Self(dialer)
    }
}

impl RelayConnector for RelayConnectorAdapter {
    fn dial(
        &self,
        purpose: RelayDialPurpose,
    ) -> Pin<Box<dyn Future<Output = io::Result<BoxedAsyncStream>> + Send + '_>> {
        self.0.dial(purpose)
    }

    fn head_start_delay(&self, has_direct_endpoints: bool) -> Duration {
        self.0.head_start_delay(has_direct_endpoints)
    }
}

pub fn to_transport_connector(dialer: Arc<dyn RelayDialer>) -> Arc<dyn RelayConnector> {
    Arc::new(RelayConnectorAdapter::new(dialer))
}

/// Start a host-side relay listener according to `config`.
pub fn start_relay_host(
    config: RelayHostConfig,
    host_id: String,
    initial_revoked: Vec<String>,
) -> io::Result<(Arc<dyn RelayHostControl>, RelayIncoming)> {
    start_relay_host_with_options(
        config,
        host_id,
        initial_revoked,
        RelayHostStartOptions::default(),
    )
}

/// Start a host-side relay listener with explicit standby pool and P2P policy options.
pub fn start_relay_host_with_options(
    config: RelayHostConfig,
    host_id: String,
    initial_revoked: Vec<String>,
    options: RelayHostStartOptions,
) -> io::Result<(Arc<dyn RelayHostControl>, RelayIncoming)> {
    match config {
        RelayHostConfig::MorinoRelay {
            url,
            public_url,
            secret,
        } => CloudflareRelayHost::start_with_options(
            url,
            public_url,
            secret,
            host_id,
            initial_revoked,
            options,
        ),
        RelayHostConfig::Tailscale {
            hostname,
            tailnet_id,
            ..
        } => TailscaleRelayHost::start(hostname, tailnet_id, options.listen_port),
    }
}

/// Construct a client-side business/PTY dialer from a persisted grant.
pub fn build_relay_dialer(grant: &RelayClientGrant) -> io::Result<Arc<dyn RelayDialer>> {
    match grant {
        RelayClientGrant::MorinoRelay {
            url,
            host_id,
            device_id,
            device_relay_key_b64,
            ..
        } => {
            let dialer = CloudflareRelayDialer::for_client(
                url.clone(),
                host_id.clone(),
                device_id.clone(),
                device_relay_key_b64,
            )?;
            Ok(Arc::new(dialer))
        }
        RelayClientGrant::Tailscale {
            target,
            port,
            enrollment_url,
            ..
        } => {
            let dialer = TailscaleRelayDialer::new(target.clone(), *port, enrollment_url.clone())?;
            Ok(Arc::new(dialer))
        }
    }
}

/// Construct a client-side P2P ICE dialer from a persisted relay grant.
pub fn build_p2p_dialer(grant: &RelayClientGrant) -> io::Result<Arc<ClientP2pDialer>> {
    match grant {
        RelayClientGrant::MorinoRelay {
            url,
            host_id,
            device_id,
            device_relay_key_b64,
            allow_p2p,
        } => {
            if !*allow_p2p {
                return Err(io::Error::new(
                    io::ErrorKind::Unsupported,
                    "P2P disabled for this relay transport",
                ));
            }
            let dialer = ClientP2pDialer::new(
                url.clone(),
                host_id.clone(),
                device_id.clone(),
                device_relay_key_b64,
            )?;
            Ok(Arc::new(dialer))
        }
        RelayClientGrant::Tailscale { .. } => Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "Tailscale does not use ICE P2P signaling",
        )),
    }
}

/// Construct a client-side pairing dialer from a `morino-pair://v1?...` endpoint descriptor.
pub fn build_pairing_dialer(
    endpoint: &RelayEndpoint,
    fallback_host_id: Option<&str>,
) -> io::Result<Arc<dyn RelayDialer>> {
    match endpoint {
        RelayEndpoint::MorinoRelay {
            url,
            host_id,
            pair_token,
        } => {
            let resolved_host_id = host_id
                .as_deref()
                .or(fallback_host_id)
                .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "missing relay host_id"))?;
            let dialer = CloudflareRelayDialer::for_pairing(
                url.clone(),
                resolved_host_id.to_owned(),
                pair_token.clone(),
            )?;
            Ok(Arc::new(dialer))
        }
        RelayEndpoint::Tailscale { target, port, .. } => {
            let dialer = TailscaleRelayDialer::new(target.clone(), *port, None)?;
            Ok(Arc::new(dialer))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn canonical_key_dedups_equivalent_urls_and_separates_public_urls() {
        let a = RelayHostConfig::MorinoRelay {
            url: "https://RELAY.example.com/".to_owned(),
            public_url: None,
            secret: "secret-1".to_owned(),
        };
        let b = RelayHostConfig::MorinoRelay {
            url: "https://relay.example.com".to_owned(),
            public_url: Some("https://relay.example.com/".to_owned()),
            secret: "secret-1".to_owned(),
        };
        let c = RelayHostConfig::MorinoRelay {
            url: "https://relay.example.com".to_owned(),
            public_url: Some("https://pub.example.com".to_owned()),
            secret: "secret-1".to_owned(),
        };
        assert_eq!(
            compute_canonical_key(&a).unwrap(),
            compute_canonical_key(&b).unwrap()
        );
        assert_ne!(
            compute_canonical_key(&a).unwrap(),
            compute_canonical_key(&c).unwrap()
        );

        let ts_a = RelayHostConfig::Tailscale {
            auth_key: None,
            hostname: "Mac-Studio".to_owned(),
            tailnet_id: Some("Example.TS.Net".to_owned()),
            state_dir: "/tmp/a".to_owned(),
        };
        let ts_b = RelayHostConfig::Tailscale {
            auth_key: Some("tskey-xxx".to_owned()),
            hostname: "mac-studio".to_owned(),
            tailnet_id: Some("example.ts.net".to_owned()),
            state_dir: "/tmp/b".to_owned(),
        };
        assert_eq!(
            compute_canonical_key(&ts_a).unwrap(),
            compute_canonical_key(&ts_b).unwrap()
        );
    }

    #[test]
    fn legacy_cloudflare_worker_alias_deserializes_as_morino_relay() {
        let raw = r#"{"kind":"cloudflare_worker","url":"https://relay.example.com","secret":"s"}"#;
        let parsed: RelayHostConfig = serde_json::from_str(raw).unwrap();
        assert!(matches!(parsed, RelayHostConfig::MorinoRelay { .. }));
        assert_eq!(
            serde_json::from_str::<RelayProviderKind>(r#""cloudflare_worker""#).unwrap(),
            RelayProviderKind::MorinoRelay
        );
    }

    #[test]
    fn endpoint_id_validation_enforces_charset_and_bounds() {
        assert!(validate_endpoint_id("relay-primary").is_ok());
        assert!(validate_endpoint_id("env-default_1").is_ok());
        assert!(validate_endpoint_id("").is_err());
        assert!(validate_endpoint_id("RelayUpper").is_err());
        assert!(validate_endpoint_id("bad/id").is_err());
        assert!(validate_endpoint_id(&"a".repeat(49)).is_err());
    }
}
