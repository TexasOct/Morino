//! Provider-agnostic relay abstraction shared by Cloudflare Workers (implemented)
//! and future in-app Tailscale (`tsnet`) support.
use std::{future::Future, io, pin::Pin, sync::Arc, time::Duration};

use morino_transport::remote_tls::{BoxedAsyncStream, RelayConnector, RelayDialPurpose};
use serde::{Deserialize, Serialize};
use tokio::sync::mpsc;

use crate::{
    cloudflare::{CloudflareRelayDialer, CloudflareRelayHost},
    p2p::ClientP2pDialer,
    protocol::{ControlFromHost, P2pCandidatePayload, P2pOfferPayload},
};

/// Supported WAN relay backends.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RelayProviderKind {
    CloudflareWorker,
    Tailscale,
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
    CloudflareWorker {
        url: String,
        secret: String,
    },
    Tailscale {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        auth_key: Option<String>,
        hostname: String,
        state_dir: String,
    },
}

/// Public pairing relay descriptor embedded inside `morino-pair://v1?...`.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum RelayEndpoint {
    CloudflareWorker {
        url: String,
        host_id: String,
        pair_token: String,
    },
    Tailscale {
        target: String,
        port: u16,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        tailnet_id: Option<String>,
    },
}

/// Long-lived per-device relay credential returned on pairing approval.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum RelayClientGrant {
    CloudflareWorker {
        url: String,
        host_id: String,
        device_id: String,
        device_relay_key_b64: String,
    },
    Tailscale {
        target: String,
        port: u16,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        tailnet_id: Option<String>,
    },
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

/// Ownership bundle handed once from [`RelayHostControl`] to the host P2P ICE driver.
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
    match config {
        RelayHostConfig::CloudflareWorker { url, secret } => {
            let (host, incoming) =
                CloudflareRelayHost::start(url, secret, host_id, initial_revoked)?;
            Ok((host, incoming))
        }
        RelayHostConfig::Tailscale { .. } => Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "in-app Tailscale relay provider is reserved for a future release",
        )),
    }
}

/// Construct a client-side business/PTY dialer from a persisted grant.
pub fn build_relay_dialer(grant: &RelayClientGrant) -> io::Result<Arc<dyn RelayDialer>> {
    match grant {
        RelayClientGrant::CloudflareWorker {
            url,
            host_id,
            device_id,
            device_relay_key_b64,
        } => {
            let dialer = CloudflareRelayDialer::for_client(
                url.clone(),
                host_id.clone(),
                device_id.clone(),
                device_relay_key_b64,
            )?;
            Ok(Arc::new(dialer))
        }
        RelayClientGrant::Tailscale { .. } => Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "in-app Tailscale relay provider is reserved for a future release",
        )),
    }
}

/// Construct a client-side P2P ICE dialer from a persisted relay grant.
pub fn build_p2p_dialer(grant: &RelayClientGrant) -> io::Result<Arc<ClientP2pDialer>> {
    match grant {
        RelayClientGrant::CloudflareWorker {
            url,
            host_id,
            device_id,
            device_relay_key_b64,
        } => {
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
            "in-app Tailscale relay provider is reserved for a future release",
        )),
    }
}

/// Construct a client-side pairing dialer from a `morino-pair://v1?...` endpoint descriptor.
pub fn build_pairing_dialer(endpoint: &RelayEndpoint) -> io::Result<Arc<dyn RelayDialer>> {
    match endpoint {
        RelayEndpoint::CloudflareWorker {
            url,
            host_id,
            pair_token,
        } => {
            let dialer = CloudflareRelayDialer::for_pairing(
                url.clone(),
                host_id.clone(),
                pair_token.clone(),
            )?;
            Ok(Arc::new(dialer))
        }
        RelayEndpoint::Tailscale { .. } => Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "in-app Tailscale relay provider is reserved for a future release",
        )),
    }
}
