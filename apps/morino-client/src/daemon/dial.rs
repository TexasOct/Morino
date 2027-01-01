//! Daemon dialing, transport handshake (`Hello/Ready`), and unified Tier 0–3
//! Happy Eyeballs multi-transport routing.
//!
//! Uses `morino-ui-ipc` (`ConnectedLane`) via `RemoteClient` to negotiate the
//! session and validate `WireBootstrap`. Failed handshakes or incompatible
//! bootstraps shut down the detached reader/socket cleanly without publishing a
//! connection. Connection establishment here does not read the workspace
//! registry; the workspace directory layer fetches and accepts it on the
//! returned connection.
#[cfg(not(any(target_os = "ios", target_os = "android")))]
use std::path::Path;
use std::{
    collections::HashMap,
    net::{IpAddr, Ipv4Addr, SocketAddr},
    path::PathBuf,
    sync::{Arc, Mutex, OnceLock, RwLock, Weak},
    time::{Duration, Instant},
};

use base64::{Engine as _, engine::general_purpose::STANDARD};
use morino_api::{BackendError, ErrorCode, ServiceId};
use morino_protocol::{ClientIdentity, OutputGrant, OutputMessage};
use morino_quic::{DemuxUdpSocket, PairedQuicClient, StunSocketHandle};
use morino_relay::{
    ClientRouteReadiness, RelayClientGrant,
    p2p::{ClientP2pDialer, P2pUdpSocket, UdpPacket},
};
#[cfg(not(any(target_os = "ios", target_os = "android")))]
use morino_transport::TransportError;
use morino_transport::{
    FrameLane, OutputConnector, TcpOutputConnector, Transport, connect_tcp,
    remote_tls::{
        DialWinner, NamedRelayConnector, PairedClient, current_network_generation,
        notify_network_changed, parse_pin_hex,
    },
};
use morino_wire::pairing::{
    WireDeviceRouteBundle, WireDirectRoute, WireRelayGrant, WireRelayGrantTarget,
    WireRouteEnrollment,
};
use tokio::sync::{Notify, watch};

use super::{
    DirectEndpointOverride,
    credentials::{CredentialStore, PairedCredentials},
    target::DaemonTarget,
};
#[cfg(any(target_os = "ios", target_os = "android"))]
use crate::ipc::connect_local_at;
#[cfg(not(any(target_os = "ios", target_os = "android")))]
use crate::{
    ipc::connect_local,
    management::{Connector, DaemonManager, FailureKind, ManagementError},
};
use crate::{
    ipc::{BusinessConnection, BusinessConnector, ClientControl, RemoteClient, RemoteError, hello},
    management::LocalProfile,
};

/// An authenticated, bootstrap-verified connection delivered by the daemon layer.
pub(crate) struct AdmittedConnection {
    pub(crate) control: ClientControl,
    pub(crate) service: ServiceId,
}

/// Structured hint surfaced when all ready tiers fail and an `UpstreamAuth`
/// overlay (such as Tailscale) is configured on the host.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct UpstreamAuthHint {
    pub(crate) endpoint_id: String,
    pub(crate) network_label: String,
    pub(crate) auth_url: String,
}

const UPSTREAM_AUTH_MARKER: &str = "MORINO_UPSTREAM_AUTH|";

pub(crate) fn format_upstream_auth_error(hint: &UpstreamAuthHint) -> String {
    format!(
        "{UPSTREAM_AUTH_MARKER}{}|{}|{}|{} authorization required",
        hint.endpoint_id, hint.network_label, hint.auth_url, hint.network_label
    )
}

pub(crate) fn parse_upstream_auth_error(message: &str) -> Option<UpstreamAuthHint> {
    let rest = message.split(UPSTREAM_AUTH_MARKER).nth(1)?;
    let mut parts = rest.splitn(4, '|');
    let endpoint_id = parts.next()?.trim().to_owned();
    let network_label = parts.next()?.trim().to_owned();
    let auth_url = parts.next()?.trim().to_owned();
    if endpoint_id.is_empty() || network_label.is_empty() {
        return None;
    }
    Some(UpstreamAuthHint {
        endpoint_id,
        network_label,
        auth_url,
    })
}

fn connect_remote(
    host: &str,
    port: u16,
    expected_backend: Option<&str>,
    identity: &ClientIdentity,
) -> Result<BusinessConnection, RemoteError> {
    let transport = connect_tcp(host, port).map_err(RemoteError::Transport)?;
    let hello = hello(&identity.name, &identity.version);
    let output = Arc::new(TcpOutputConnector::new(host.to_owned(), port));
    let (client, bootstrap) = RemoteClient::connect_with_output(transport, &hello, Some(output))?;
    if let Some(expected) = expected_backend
        && client.server().backend_id != expected
    {
        return Err(RemoteError::Operation(BackendError::new(
            ErrorCode::WrongBackend,
            format!(
                "remote endpoint {host}:{port} is backend {}, expected {expected}",
                client.server().backend_id
            ),
        )));
    }
    Ok(BusinessConnection { client, bootstrap })
}

/// Remote `scheme://host:port` attachment over TCP (with empty auth stub).
pub(crate) struct RemoteSocketConnector {
    pub host: String,
    pub port: u16,
    pub expected_backend: Option<String>,
    pub identity: ClientIdentity,
}

impl BusinessConnector for RemoteSocketConnector {
    fn connect(&self) -> Result<BusinessConnection, RemoteError> {
        let connection = connect_remote(
            &self.host,
            self.port,
            self.expected_backend.as_deref(),
            &self.identity,
        )?;
        crate::logging::connected();
        Ok(connection)
    }
}

const DIRECT_QUIC_HEAD_START: Duration = Duration::from_millis(150);
const P2P_TIER_START: Duration = Duration::from_millis(300);
const P2P_HEAD_START: Duration = Duration::from_millis(1000);
const P2P_ICE_TIMEOUT: Duration = Duration::from_secs(6);
const LANE_WRITE_TIMEOUT: Duration = Duration::from_secs(4);
const ROUTE_COOLDOWN: Duration = Duration::from_secs(30);
const MAX_P2P_CANDIDATES: usize = 2;

struct StunHandleAdapter(StunSocketHandle);

impl P2pUdpSocket for StunHandleAdapter {
    fn local_addr(&self) -> SocketAddr {
        self.0.local_addr()
    }

    fn send_to<'a>(
        &'a self,
        data: &'a [u8],
        to: SocketAddr,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = std::io::Result<usize>> + Send + 'a>>
    {
        Box::pin(self.0.send_to(data, to))
    }

    fn recv_from<'a>(
        &'a mut self,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Option<UdpPacket>> + Send + 'a>> {
        Box::pin(async move {
            self.0.recv_from().await.map(|pkt| UdpPacket {
                data: pkt.data,
                from: pkt.from,
            })
        })
    }
}

/// Active transport carrier chosen by Happy Eyeballs (internal routing only —
/// never displayed in daily host list/detail views).
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) enum ActiveCarrier {
    Unknown,
    DirectQuic { endpoint: String },
    DirectTls { endpoint: String },
    OverlayTls { endpoint_id: String, label: String },
    P2pQuic { endpoint_id: String, label: String },
    RelayTls { endpoint_id: String, label: String },
}

impl ActiveCarrier {
    fn is_remote_relay_or_p2p(&self) -> bool {
        matches!(self, Self::P2pQuic { .. } | Self::RelayTls { .. })
    }

    fn label(&self) -> &'static str {
        match self {
            Self::Unknown => "unknown",
            Self::DirectQuic { .. } => "direct_quic",
            Self::DirectTls { .. } => "direct_tls",
            Self::OverlayTls { .. } => "overlay_tls",
            Self::P2pQuic { .. } => "p2p_quic",
            Self::RelayTls { .. } => "relay",
        }
    }
}

/// Live per-host route table updated in place by `host.device_routes_observe`,
/// `user_override`, and offline DHCP IP discovery.
#[derive(Clone, Debug, Default)]
pub(crate) struct ClientRouteTable {
    pub(crate) route_revision: u64,
    pub(crate) direct: Option<WireDirectRoute>,
    pub(crate) relays: Vec<WireRelayGrant>,
    pub(crate) user_override: Option<DirectEndpointOverride>,
    pub(crate) discovered_direct: Option<(Vec<String>, u16)>,
}

impl ClientRouteTable {
    fn merged_direct(&self) -> Option<(Vec<String>, u16)> {
        let mut endpoints: Vec<String> = Vec::new();
        let mut port = 0u16;
        if let Some(ov) = &self.user_override {
            port = ov.port;
            endpoints.push(ov.host.clone());
        }
        if let Some((disc_eps, disc_port)) = &self.discovered_direct
            && *disc_port != 0
        {
            if port == 0 {
                port = *disc_port;
            }
            if port == *disc_port {
                for ep in disc_eps {
                    let trimmed = ep.trim();
                    if !trimmed.is_empty() && !endpoints.iter().any(|item| item == trimmed) {
                        endpoints.push(trimmed.to_owned());
                    }
                }
            }
        }
        if let Some(direct) = &self.direct
            && direct.port != 0
        {
            if port == 0 {
                port = direct.port;
            }
            if port == direct.port {
                for ep in &direct.endpoints {
                    let trimmed = ep.trim();
                    if !trimmed.is_empty() && !endpoints.iter().any(|item| item == trimmed) {
                        endpoints.push(trimmed.to_owned());
                    }
                }
            }
        }
        (port != 0 && !endpoints.is_empty()).then_some((endpoints, port))
    }

    fn from_credentials(
        creds: &PairedCredentials,
        fallback_endpoints: &[String],
        fallback_port: u16,
        user_override: Option<DirectEndpointOverride>,
    ) -> Self {
        let direct = match creds.direct.clone() {
            Some(mut d) => {
                if fallback_port == d.port {
                    for ep in fallback_endpoints {
                        let trimmed = ep.trim();
                        if !trimmed.is_empty()
                            && !d.endpoints.iter().any(|existing| existing == trimmed)
                        {
                            d.endpoints.push(trimmed.to_owned());
                        }
                    }
                }
                Some(d)
            }
            None => {
                if fallback_port != 0 && !fallback_endpoints.is_empty() {
                    Some(WireDirectRoute {
                        endpoints: fallback_endpoints.to_vec(),
                        port: fallback_port,
                    })
                } else {
                    None
                }
            }
        };
        Self {
            route_revision: creds.route_revision,
            direct,
            relays: creds.effective_relays(),
            user_override,
            discovered_direct: None,
        }
    }
}

fn lane_registry() -> &'static Mutex<HashMap<String, Weak<PairedRemoteLane>>> {
    static REGISTRY: OnceLock<Mutex<HashMap<String, Weak<PairedRemoteLane>>>> = OnceLock::new();
    REGISTRY.get_or_init(|| Mutex::new(HashMap::new()))
}

fn register_live_lane(device_id: &str, lane: &Arc<PairedRemoteLane>) {
    if let Ok(mut map) = lane_registry().lock() {
        map.retain(|_, weak| weak.strong_count() > 0);
        map.insert(device_id.to_owned(), Arc::downgrade(lane));
    }
}

fn lookup_live_lane(device_id: &str) -> Option<Arc<PairedRemoteLane>> {
    lane_registry()
        .lock()
        .ok()
        .and_then(|map| map.get(device_id).and_then(Weak::upgrade))
}

/// Apply an updated [`WireDeviceRouteBundle`] into any live dialer lane for `device_id`.
pub(crate) fn apply_live_routes(device_id: &str, bundle: &WireDeviceRouteBundle) {
    let Some(lane) = lookup_live_lane(device_id) else {
        return;
    };
    if let Ok(mut table) = lane.routes.write()
        && (table.route_revision == 0 || bundle.route_revision > table.route_revision)
    {
        table.route_revision = bundle.route_revision;
        table.direct = bundle.direct.clone();
        table.relays = bundle.relays.clone();
    }
}

/// Inject freshly discovered LAN endpoints (from mDNS/UDP self-healing) into Tier 0.
pub(crate) fn inject_discovered_direct(device_id: &str, endpoints: Vec<String>, port: u16) {
    if port == 0 || endpoints.is_empty() {
        return;
    }
    let Some(lane) = lookup_live_lane(device_id) else {
        return;
    };
    if let Ok(mut table) = lane.routes.write() {
        table.discovered_direct = Some((endpoints, port));
    }
}

/// Clear all per-`(network_gen, endpoint_id)` cooldowns on OS network transition.
pub(crate) fn notify_network_transition() -> u64 {
    let generation = notify_network_changed();
    if let Ok(map) = lane_registry().lock() {
        for weak in map.values() {
            if let Some(lane) = weak.upgrade()
                && let Ok(mut cooldowns) = lane.cooldowns.lock()
            {
                cooldowns.clear();
            }
        }
    }
    generation
}

/// Check whether a live paired lane is currently riding Relay/P2P while Direct routes exist.
pub(crate) fn should_promote_to_lan(device_id: &str) -> bool {
    let Some(lane) = lookup_live_lane(device_id) else {
        return false;
    };
    let on_relay = lane
        .carrier
        .lock()
        .is_ok_and(|carrier| carrier.is_remote_relay_or_p2p());
    let has_direct = lane
        .routes
        .read()
        .ok()
        .and_then(|table| table.merged_direct())
        .is_some();
    on_relay && has_direct
}

/// Perform a full TLS 1.3 + SPKI Pin + mTLS identity probe against direct candidates
/// for safe Wi-Fi return promotion (prevents captive-portal false positives).
pub(crate) fn probe_direct_identity(device_id: &str, timeout: Duration) -> Option<String> {
    let lane = lookup_live_lane(device_id)?;
    let (endpoints, port) = lane.routes.read().ok()?.merged_direct()?;
    let tls = lane.build_tls_client(endpoints.clone(), port).ok()?;
    PairedRemoteLane::run_blocking(async move {
        tls.probe_direct_identity(&endpoints, port, timeout)
            .await
            .map_err(morino_transport::TransportError::Io)
    })
    .ok()
}

fn to_relay_client_grant(wire: &WireRelayGrant) -> RelayClientGrant {
    match &wire.target {
        WireRelayGrantTarget::MorinoRelay {
            url,
            host_id,
            device_id,
            device_relay_key_b64,
            allow_p2p,
        } => RelayClientGrant::MorinoRelay {
            url: url.clone(),
            host_id: host_id.clone(),
            device_id: device_id.clone(),
            device_relay_key_b64: device_relay_key_b64.clone(),
            allow_p2p: *allow_p2p,
        },
        WireRelayGrantTarget::Tailscale {
            target,
            port,
            tailnet_id,
            enrollment_url,
        } => RelayClientGrant::Tailscale {
            target: target.clone(),
            port: *port,
            tailnet_id: tailnet_id.clone(),
            enrollment_url: enrollment_url.clone(),
        },
    }
}

struct PreparedRelay {
    endpoint_id: String,
    label: String,
    priority: u16,
    connector: NamedRelayConnector,
    p2p_dialer: Option<Arc<ClientP2pDialer>>,
}

struct PairedRemoteLane {
    routes: Arc<RwLock<ClientRouteTable>>,
    pin: [u8; 32],
    client_cert: Vec<u8>,
    client_key: Vec<u8>,
    quic_disabled: bool,
    direct_quic: Mutex<Option<(Vec<String>, u16, PairedQuicClient)>>,
    p2p_quic: Option<PairedQuicClient>,
    p2p_stop: Mutex<Option<watch::Sender<bool>>>,
    cooldowns: Mutex<HashMap<(u64, String), Instant>>,
    carrier: Mutex<ActiveCarrier>,
}

impl PairedRemoteLane {
    fn new(
        routes: ClientRouteTable,
        pin: [u8; 32],
        client_cert: Vec<u8>,
        client_key: Vec<u8>,
    ) -> Self {
        let quic_disabled = std::env::var_os("MORINO_DISABLE_QUIC").is_some_and(|v| v == "1");
        let p2p_quic = if !quic_disabled {
            PairedQuicClient::new_p2p(pin, client_cert.clone(), client_key.clone()).ok()
        } else {
            None
        };
        Self {
            routes: Arc::new(RwLock::new(routes)),
            pin,
            client_cert,
            client_key,
            quic_disabled,
            direct_quic: Mutex::new(None),
            p2p_quic,
            p2p_stop: Mutex::new(None),
            cooldowns: Mutex::new(HashMap::new()),
            carrier: Mutex::new(ActiveCarrier::Unknown),
        }
    }

    fn build_tls_client(&self, endpoints: Vec<String>, port: u16) -> std::io::Result<PairedClient> {
        PairedClient::new(
            endpoints,
            port,
            self.pin,
            self.client_cert.clone(),
            self.client_key.clone(),
        )
    }

    fn direct_quic_for(&self, endpoints: &[String], port: u16) -> Option<PairedQuicClient> {
        if self.quic_disabled || port == 0 || endpoints.is_empty() {
            return None;
        }
        let mut slot = self.direct_quic.lock().ok()?;
        if let Some((cached_eps, cached_port, client)) = slot.as_ref()
            && *cached_port == port
            && cached_eps == endpoints
        {
            return Some(client.clone());
        }
        if let Some((_, _, old)) = slot.take() {
            old.close();
        }
        let created = PairedQuicClient::new(
            endpoints.to_vec(),
            port,
            self.pin,
            self.client_cert.clone(),
            self.client_key.clone(),
        )
        .ok()?;
        *slot = Some((endpoints.to_vec(), port, created.clone()));
        Some(created)
    }

    fn run_blocking<T>(
        fut: impl std::future::Future<Output = Result<T, morino_transport::TransportError>>
        + Send
        + 'static,
    ) -> Result<T, morino_transport::TransportError>
    where
        T: Send + 'static,
    {
        use tokio::runtime::{Handle, RuntimeFlavor};

        let (sender, receiver) = std::sync::mpsc::sync_channel(1);
        morino_ui_core::ipc::async_runtime::io_runtime().spawn(async move {
            let _ = sender.send(fut.await);
        });
        let wait = || {
            receiver
                .recv()
                .map_err(|_| morino_transport::TransportError::Closed)
        };
        if Handle::try_current()
            .is_ok_and(|handle| handle.runtime_flavor() == RuntimeFlavor::MultiThread)
        {
            tokio::task::block_in_place(wait)?
        } else {
            wait()?
        }
    }

    fn record_failure(&self, network_gen: u64, endpoint_id: &str) {
        if let Ok(mut map) = self.cooldowns.lock() {
            map.insert(
                (network_gen, endpoint_id.to_owned()),
                Instant::now() + ROUTE_COOLDOWN,
            );
        }
    }

    fn is_cooled_down(&self, network_gen: u64, endpoint_id: &str) -> bool {
        let now = Instant::now();
        let Ok(mut map) = self.cooldowns.lock() else {
            return false;
        };
        if let Some(until) = map.get(&(network_gen, endpoint_id.to_owned())) {
            if *until > now {
                return true;
            }
            map.remove(&(network_gen, endpoint_id.to_owned()));
        }
        false
    }

    fn prepare_routes(
        &self,
        network_gen: u64,
    ) -> (
        Option<(Vec<String>, u16)>,
        Vec<PreparedRelay>,
        Vec<PreparedRelay>,
        Option<UpstreamAuthHint>,
    ) {
        let table = self
            .routes
            .read()
            .map(|guard| guard.clone())
            .unwrap_or_default();
        let direct = table.merged_direct();
        let mut grants = table.relays;
        grants.sort_by_key(|grant| grant.priority);

        let mut overlays = Vec::new();
        let mut relays = Vec::new();
        let mut upstream_auth_hint: Option<UpstreamAuthHint> = None;

        for grant in grants {
            let client_grant = to_relay_client_grant(&grant);
            let Ok(dialer) = morino_relay::build_relay_dialer(&client_grant) else {
                continue;
            };
            match dialer.readiness() {
                ClientRouteReadiness::Ready => {}
                ClientRouteReadiness::NeedsUpstreamAuth {
                    network_label,
                    auth_url,
                } => {
                    if upstream_auth_hint.is_none() {
                        upstream_auth_hint = Some(UpstreamAuthHint {
                            endpoint_id: grant.endpoint_id,
                            network_label,
                            auth_url,
                        });
                    }
                    continue;
                }
                ClientRouteReadiness::Unavailable { .. } => continue,
            }
            let is_overlay = matches!(grant.enrollment, WireRouteEnrollment::UpstreamAuth { .. });
            let p2p_dialer = if is_overlay {
                None
            } else {
                morino_relay::build_p2p_dialer(&client_grant).ok()
            };
            let prepared = PreparedRelay {
                endpoint_id: grant.endpoint_id.clone(),
                label: grant.label.clone(),
                priority: grant.priority,
                connector: NamedRelayConnector {
                    endpoint_id: grant.endpoint_id,
                    label: grant.label,
                    priority: grant.priority,
                    connector: morino_relay::to_transport_connector(dialer),
                },
                p2p_dialer,
            };
            if is_overlay {
                overlays.push(prepared);
            } else {
                relays.push(prepared);
            }
        }

        // Put non-cooled-down relays first; keep cooled-down ones as fallback if all are cooling.
        relays.sort_by_key(|item| {
            (
                self.is_cooled_down(network_gen, &item.endpoint_id),
                item.priority,
            )
        });
        overlays.sort_by_key(|item| {
            (
                self.is_cooled_down(network_gen, &item.endpoint_id),
                item.priority,
            )
        });
        (direct, overlays, relays, upstream_auth_hint)
    }

    fn dial_business(&self) -> Result<FrameLane, morino_transport::TransportError> {
        let dial_started = Instant::now();
        let network_gen = current_network_generation();
        let (direct, overlays, relays, upstream_auth_hint) = self.prepare_routes(network_gen);

        let direct_quic = direct
            .as_ref()
            .and_then(|(eps, port)| self.direct_quic_for(eps, *port));
        let direct_tls = direct
            .as_ref()
            .and_then(|(eps, port)| self.build_tls_client(eps.clone(), *port).ok());
        let empty_tls = self.build_tls_client(Vec::new(), 0).ok();
        let p2p_quic = self.p2p_quic.clone();

        let p2p_candidates: Vec<(String, String, Arc<ClientP2pDialer>)> = relays
            .iter()
            .filter_map(|item| {
                item.p2p_dialer
                    .clone()
                    .map(|dialer| (item.endpoint_id.clone(), item.label.clone(), dialer))
            })
            .take(MAX_P2P_CANDIDATES)
            .collect();
        let relay_connectors: Vec<NamedRelayConnector> =
            relays.iter().map(|item| item.connector.clone()).collect();
        let overlay_connectors: Vec<NamedRelayConnector> =
            overlays.iter().map(|item| item.connector.clone()).collect();
        let has_direct = direct.is_some();
        let has_p2p = p2p_quic.is_some() && !p2p_candidates.is_empty();
        let has_ready_overlays = !overlay_connectors.is_empty();
        let has_ready_relays = !relay_connectors.is_empty();

        if !has_direct && !has_ready_overlays && !has_ready_relays {
            if let Some(hint) = upstream_auth_hint {
                return Err(morino_transport::TransportError::Io(std::io::Error::new(
                    std::io::ErrorKind::PermissionDenied,
                    format_upstream_auth_error(&hint),
                )));
            }
            return Err(morino_transport::TransportError::Io(std::io::Error::new(
                std::io::ErrorKind::NotConnected,
                "no reachable host routes configured",
            )));
        }

        let failed_ids = Arc::new(Mutex::new(Vec::<String>::new()));
        let failed_ids_bg = failed_ids.clone();
        let outcome = Self::run_blocking(async move {
            let direct_failed = Arc::new(Notify::new());
            let tier0_failed = Arc::new(Notify::new());
            let p2p_failed = Arc::new(Notify::new());
            let mut set = tokio::task::JoinSet::new();

            // Tier 0 (0ms): Direct QUIC
            if let Some(quic) = direct_quic {
                let tier0_notify = tier0_failed.clone();
                let direct_notify = direct_failed.clone();
                let has_direct_tls = direct_tls.is_some();
                set.spawn(async move {
                    match quic.connect_business(LANE_WRITE_TIMEOUT).await {
                        Ok((endpoint, lane)) => Ok((
                            ActiveCarrier::DirectQuic { endpoint },
                            lane,
                            None::<watch::Sender<bool>>,
                            "none",
                        )),
                        Err(err) => {
                            tier0_notify.notify_one();
                            if !has_direct_tls {
                                direct_notify.notify_one();
                            }
                            Err(err)
                        }
                    }
                });
            }

            // Tier 0 (0ms): Ready UpstreamAuth overlay relays (e.g., joined Tailscale)
            if has_ready_overlays
                && let Some(tls) = direct_tls.clone().or_else(|| empty_tls.clone())
            {
                let overlay_list = overlay_connectors.clone();
                let failed_ref = failed_ids_bg.clone();
                set.spawn(async move {
                    match tls
                        .connect_relays_staggered(&overlay_list, LANE_WRITE_TIMEOUT)
                        .await
                    {
                        Ok((winner, lane)) => {
                            let (endpoint_id, label) = match winner {
                                DialWinner::Relay { endpoint_id, label } => (endpoint_id, label),
                                DialWinner::Direct(ep) => (ep.clone(), ep),
                            };
                            Ok((
                                ActiveCarrier::OverlayTls { endpoint_id, label },
                                lane,
                                None,
                                "none",
                            ))
                        }
                        Err(err) => {
                            if let Ok(mut list) = failed_ref.lock() {
                                for item in &overlay_list {
                                    list.push(item.endpoint_id.clone());
                                }
                            }
                            Err(err)
                        }
                    }
                });
            }

            // Tier 1 (+150ms or Tier 0 fast-fail): Direct TCP+TLS
            if let Some(tls) = direct_tls {
                let wait_tier0 = tier0_failed.clone();
                let direct_notify = direct_failed.clone();
                let skip_delay = !has_direct;
                set.spawn(async move {
                    if !skip_delay {
                        tokio::select! {
                            () = tokio::time::sleep(DIRECT_QUIC_HEAD_START) => {}
                            () = wait_tier0.notified() => {}
                        }
                    }
                    match tls.connect_direct(LANE_WRITE_TIMEOUT).await {
                        Ok((endpoint, lane)) => Ok((
                            ActiveCarrier::DirectTls { endpoint },
                            lane,
                            None,
                            "quic_fallback",
                        )),
                        Err(err) => {
                            direct_notify.notify_one();
                            Err(err)
                        }
                    }
                });
            }

            // Tier 2 (+300ms, or 0ms if no Direct / Direct fast-fail): ICE + P2P QUIC
            if has_p2p && let Some(p2p_quic_client) = p2p_quic {
                let wait_direct = direct_failed.clone();
                let p2p_done = p2p_failed.clone();
                let failed_ref = failed_ids_bg.clone();
                set.spawn(async move {
                    if has_direct {
                        tokio::select! {
                            () = tokio::time::sleep(P2P_TIER_START) => {}
                            () = wait_direct.notified() => {}
                        }
                    }
                    let mut last_err = morino_transport::TransportError::Closed;
                    for (endpoint_id, label, p2p) in p2p_candidates {
                        let attempt = async {
                            let bind_addr = SocketAddr::new(IpAddr::V4(Ipv4Addr::UNSPECIFIED), 0);
                            let (demux_socket, stun_handle) = DemuxUdpSocket::bind(bind_addr)
                                .map_err(morino_transport::TransportError::Io)?;
                            let (stop_tx, stop_rx) = watch::channel(false);
                            let nominated = p2p
                                .punch(StunHandleAdapter(stun_handle), P2P_ICE_TIMEOUT, stop_rx)
                                .await
                                .map_err(morino_transport::TransportError::Io)?;
                            let lane = match p2p_quic_client
                                .connect_over_socket(demux_socket, nominated, LANE_WRITE_TIMEOUT)
                                .await
                            {
                                Ok(lane) => lane,
                                Err(err) => {
                                    stop_tx.send_replace(true);
                                    return Err(err);
                                }
                            };
                            Ok((
                                ActiveCarrier::P2pQuic {
                                    endpoint_id: endpoint_id.clone(),
                                    label: label.clone(),
                                },
                                lane,
                                Some(stop_tx),
                                "none",
                            ))
                        }
                        .await;
                        match attempt {
                            Ok(winner) => return Ok(winner),
                            Err(err) => {
                                if let Ok(mut list) = failed_ref.lock() {
                                    list.push(endpoint_id);
                                }
                                last_err = err;
                            }
                        }
                    }
                    p2p_done.notify_one();
                    Err(last_err)
                });
            }

            // Tier 3 (Tier 2 + 1000ms or P2P fast-fail; or Tier 2 immediately if no P2P): Relays
            if has_ready_relays && let Some(tls) = empty_tls {
                let wait_direct = direct_failed.clone();
                let wait_p2p = p2p_failed.clone();
                let relay_list = relay_connectors.clone();
                let failed_ref = failed_ids_bg.clone();
                set.spawn(async move {
                    if has_direct {
                        tokio::select! {
                            () = tokio::time::sleep(P2P_TIER_START) => {}
                            () = wait_direct.notified() => {}
                        }
                    }
                    if has_p2p {
                        tokio::select! {
                            () = tokio::time::sleep(P2P_HEAD_START) => {}
                            () = wait_p2p.notified() => {}
                        }
                    }
                    match tls
                        .connect_relays_staggered(&relay_list, LANE_WRITE_TIMEOUT)
                        .await
                    {
                        Ok((winner, lane)) => {
                            let (endpoint_id, label) = match winner {
                                DialWinner::Relay { endpoint_id, label } => (endpoint_id, label),
                                DialWinner::Direct(ep) => (ep.clone(), ep),
                            };
                            Ok((
                                ActiveCarrier::RelayTls { endpoint_id, label },
                                lane,
                                None,
                                if has_p2p { "p2p_fallback" } else { "disabled" },
                            ))
                        }
                        Err(err) => {
                            if let Ok(mut list) = failed_ref.lock() {
                                for item in &relay_list {
                                    list.push(item.endpoint_id.clone());
                                }
                            }
                            Err(err)
                        }
                    }
                });
            }

            let mut last_err = None;
            while let Some(joined) = set.join_next().await {
                match joined {
                    Ok(Ok(winner)) => {
                        set.abort_all();
                        return Ok(winner);
                    }
                    Ok(Err(err)) => {
                        last_err = Some(err);
                    }
                    Err(_) => {}
                }
            }
            Err(last_err.unwrap_or(morino_transport::TransportError::Closed))
        });

        match outcome {
            Ok((winner, lane, next_p2p_stop, fallback_label)) => {
                crate::logging::remote_carrier(
                    if has_direct { "direct" } else { "relay" },
                    winner.label(),
                    fallback_label,
                    dial_started.elapsed(),
                );
                if let Ok(mut slot) = self.carrier.lock() {
                    *slot = winner;
                }
                if let Ok(mut slot) = self.p2p_stop.lock()
                    && let Some(prev) = std::mem::replace(&mut *slot, next_p2p_stop)
                {
                    prev.send_replace(true);
                }
                Ok(lane)
            }
            Err(err) => {
                if let Ok(list) = failed_ids.lock() {
                    for id in list.iter() {
                        self.record_failure(network_gen, id);
                    }
                }
                if let Some(hint) = upstream_auth_hint {
                    return Err(morino_transport::TransportError::Io(std::io::Error::new(
                        std::io::ErrorKind::PermissionDenied,
                        format_upstream_auth_error(&hint),
                    )));
                }
                Err(err)
            }
        }
    }

    fn dial_output(&self) -> Result<FrameLane, morino_transport::TransportError> {
        let active = self
            .carrier
            .lock()
            .map(|s| s.clone())
            .unwrap_or(ActiveCarrier::Unknown);
        let direct = self.routes.read().ok().and_then(|t| t.merged_direct());
        let direct_quic = if matches!(active, ActiveCarrier::DirectQuic { .. }) {
            direct
                .as_ref()
                .and_then(|(eps, port)| self.direct_quic_for(eps, *port))
        } else {
            None
        };
        let p2p_quic = matches!(active, ActiveCarrier::P2pQuic { .. })
            .then(|| self.p2p_quic.clone())
            .flatten();
        let sticky_relay = match &active {
            ActiveCarrier::RelayTls { endpoint_id, .. }
            | ActiveCarrier::OverlayTls { endpoint_id, .. } => {
                let table = self.routes.read().ok().map(|t| t.clone());
                table.and_then(|t| {
                    t.relays
                        .into_iter()
                        .find(|grant| grant.endpoint_id == *endpoint_id)
                        .and_then(|grant| {
                            let client_grant = to_relay_client_grant(&grant);
                            let dialer = morino_relay::build_relay_dialer(&client_grant).ok()?;
                            Some(NamedRelayConnector {
                                endpoint_id: grant.endpoint_id,
                                label: grant.label,
                                priority: grant.priority,
                                connector: morino_relay::to_transport_connector(dialer),
                            })
                        })
                })
            }
            _ => None,
        };
        let sticky_direct = if matches!(active, ActiveCarrier::DirectTls { .. }) {
            direct
                .as_ref()
                .and_then(|(eps, port)| self.build_tls_client(eps.clone(), *port).ok())
        } else {
            None
        };
        let empty_tls = self.build_tls_client(Vec::new(), 0).ok();

        let sticky = Self::run_blocking(async move {
            if let Some(quic) = direct_quic
                && let Ok(lane) = quic.open_output_lane(LANE_WRITE_TIMEOUT).await
            {
                return Ok(lane);
            }
            if let Some(quic) = p2p_quic
                && let Ok(lane) = quic.open_output_lane(LANE_WRITE_TIMEOUT).await
            {
                return Ok(lane);
            }
            if let Some(tls) = sticky_direct
                && let Ok((_, lane)) = tls.connect_direct(LANE_WRITE_TIMEOUT).await
            {
                return Ok(lane);
            }
            if let Some(relay) = sticky_relay
                && let Some(tls) = empty_tls
                && let Ok(lane) = tls.connect_via_relay(&relay, LANE_WRITE_TIMEOUT).await
            {
                return Ok(lane);
            }
            Err(morino_transport::TransportError::Closed)
        });
        if let Ok(lane) = sticky {
            return Ok(lane);
        }
        self.dial_business()
    }
}

impl Drop for PairedRemoteLane {
    fn drop(&mut self) {
        if let Ok(mut slot) = self.p2p_stop.lock()
            && let Some(stop) = slot.take()
        {
            stop.send_replace(true);
        }
        if let Ok(mut slot) = self.direct_quic.lock()
            && let Some((_, _, quic)) = slot.take()
        {
            quic.close();
        }
        if let Some(quic) = &self.p2p_quic {
            quic.close();
        }
    }
}

impl OutputConnector for PairedRemoteLane {
    fn connect(&self, grant: OutputGrant) -> Result<FrameLane, morino_transport::TransportError> {
        let frame = OutputMessage::Bind {
            grant,
            credential: Vec::new(),
        }
        .encode()
        .map_err(|_| morino_transport::TransportError::Closed)?;
        let mut lane = self.dial_output()?;
        lane.send(&frame)?;
        Ok(lane)
    }
}

struct PairedTlsConnector {
    endpoints: Vec<String>,
    port: u16,
    server_pin: String,
    device_id: String,
    expected_backend: Option<String>,
    credentials_directory: PathBuf,
    user_override: Option<DirectEndpointOverride>,
    identity: ClientIdentity,
}

impl BusinessConnector for PairedTlsConnector {
    fn connect(&self) -> Result<BusinessConnection, RemoteError> {
        let creds = CredentialStore::new(&self.credentials_directory)
            .load(&self.device_id)
            .map_err(|error| {
                RemoteError::Unauthorized(format!("paired device credentials unavailable: {error}"))
            })?;
        let pin = parse_pin_hex(&self.server_pin).map_err(|error| {
            RemoteError::Unauthorized(format!("invalid pinned server identity: {error}"))
        })?;
        let client_cert = STANDARD
            .decode(creds.client_cert_der_b64.trim())
            .map_err(|_| {
                RemoteError::Unauthorized("invalid paired client certificate encoding".into())
            })?;
        let client_key = STANDARD
            .decode(creds.client_key_der_b64.trim())
            .map_err(|_| RemoteError::Unauthorized("invalid paired client key encoding".into()))?;
        let table = ClientRouteTable::from_credentials(
            &creds,
            &self.endpoints,
            self.port,
            self.user_override.clone(),
        );
        let lane = Arc::new(PairedRemoteLane::new(table, pin, client_cert, client_key));
        register_live_lane(&self.device_id, &lane);
        let (client, bootstrap) = RemoteClient::connect_lane(
            lane.dial_business().map_err(RemoteError::Transport)?,
            &hello(&self.identity.name, &self.identity.version),
            Some(lane),
        )?;
        if let Some(expected) = self.expected_backend.as_deref()
            && client.server().backend_id != expected
        {
            return Err(RemoteError::Operation(BackendError::new(
                ErrorCode::WrongBackend,
                format!(
                    "paired host is backend {}, expected {expected}",
                    client.server().backend_id
                ),
            )));
        }
        crate::logging::connected();
        Ok(BusinessConnection { client, bootstrap })
    }
}

#[cfg(any(target_os = "ios", target_os = "android"))]
struct PinnedLocalSocketConnector {
    socket: PathBuf,
    expected_backend: Option<String>,
    identity: ClientIdentity,
}

#[cfg(any(target_os = "ios", target_os = "android"))]
impl BusinessConnector for PinnedLocalSocketConnector {
    fn connect(&self) -> Result<BusinessConnection, RemoteError> {
        connect_local_at(
            &self.socket,
            self.expected_backend.as_deref(),
            &self.identity,
        )
    }
}

#[cfg(not(any(target_os = "ios", target_os = "android")))]
struct LocalBusinessConnector {
    identity: ClientIdentity,
}

#[cfg(not(any(target_os = "ios", target_os = "android")))]
impl Connector for LocalBusinessConnector {
    type Connection = BusinessConnection;

    fn connect(&self, socket: &Path) -> Result<(Self::Connection, String), ManagementError> {
        let result = connect_local(socket, &self.identity);
        match result {
            Ok(connection) => {
                let backend = connection.client.server().backend_id.clone();
                Ok((connection, backend))
            }
            Err(error) => {
                let kind = match &error {
                    RemoteError::Transport(TransportError::Io(e))
                        if matches!(
                            e.kind(),
                            std::io::ErrorKind::NotFound | std::io::ErrorKind::ConnectionRefused
                        ) =>
                    {
                        FailureKind::Unavailable
                    }
                    RemoteError::Unauthorized(_) => FailureKind::Denied,
                    RemoteError::Operation(e) if e.code == ErrorCode::Unsupported => {
                        FailureKind::Incompatible
                    }
                    RemoteError::Handshake(_)
                    | RemoteError::Protocol(_)
                    | RemoteError::Unsupported(_) => FailureKind::Incompatible,
                    _ => FailureKind::Io,
                };
                Err(ManagementError::new(
                    kind,
                    "business connection",
                    error.to_string(),
                ))
            }
        }
    }
}

/// A managed local endpoint: the desktop factory tries the existing socket first
/// and starts the bundled daemon via supervisor only when nothing answers and
/// the profile permits managed startup. Mobile builds attach only.
#[cfg(not(any(target_os = "ios", target_os = "android")))]
pub(crate) struct LocalConnectionFactory {
    manager: DaemonManager<LocalBusinessConnector>,
}

#[cfg(not(any(target_os = "ios", target_os = "android")))]
impl LocalConnectionFactory {
    pub fn new(profile: LocalProfile, identity: ClientIdentity) -> Self {
        Self {
            manager: DaemonManager::new(profile, LocalBusinessConnector { identity }),
        }
    }
}

#[cfg(not(any(target_os = "ios", target_os = "android")))]
impl BusinessConnector for LocalConnectionFactory {
    fn connect(&self) -> Result<BusinessConnection, RemoteError> {
        match self.manager.connect() {
            Ok(connection) => {
                crate::logging::connected();
                Ok(connection)
            }
            Err(error) => {
                crate::logging::connect_failed(error.kind());
                Err(RemoteError::Management(error))
            }
        }
    }
}

pub(crate) fn connect_profile(
    profile: LocalProfile,
    client_name: impl Into<String>,
    client_version: impl Into<String>,
) -> Result<ClientControl, RemoteError> {
    let identity = ClientIdentity {
        name: client_name.into(),
        version: client_version.into(),
    };
    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    let connector: Arc<dyn BusinessConnector> =
        Arc::new(LocalConnectionFactory::new(profile, identity));
    #[cfg(any(target_os = "ios", target_os = "android"))]
    let connector: Arc<dyn BusinessConnector> = Arc::new(PinnedLocalSocketConnector {
        socket: profile.socket().to_path_buf(),
        expected_backend: profile.expected_backend().map(str::to_owned),
        identity,
    });
    ClientControl::connect_with_connector(connector)
}

pub(crate) fn connect_remote_endpoint(
    host: impl Into<String>,
    port: u16,
    expected_backend: Option<String>,
    client_name: impl Into<String>,
    client_version: impl Into<String>,
) -> Result<ClientControl, RemoteError> {
    ClientControl::connect_with_connector(Arc::new(RemoteSocketConnector {
        host: host.into(),
        port,
        expected_backend,
        identity: ClientIdentity {
            name: client_name.into(),
            version: client_version.into(),
        },
    }))
}

impl ClientControl {
    /// Capture local startup authority at the native composition boundary.
    pub fn connect_profile(
        profile: LocalProfile,
        client_name: impl Into<String>,
        client_version: impl Into<String>,
    ) -> Result<Self, RemoteError> {
        connect_profile(profile, client_name, client_version)
    }

    /// Connect to a remote daemon endpoint (`tcp://` / `morino://`) with an
    /// optional pinned backend identity and empty auth stub.
    pub fn connect_remote(
        host: impl Into<String>,
        port: u16,
        expected_backend: Option<String>,
        client_name: impl Into<String>,
        client_version: impl Into<String>,
    ) -> Result<Self, RemoteError> {
        connect_remote_endpoint(host, port, expected_backend, client_name, client_version)
    }
}

pub(crate) fn connect_target(
    target: &DaemonTarget,
    client_name: &str,
    client_version: &str,
) -> Result<AdmittedConnection, RemoteError> {
    let control = match target {
        #[cfg(test)]
        DaemonTarget::Connector(connector) => {
            ClientControl::connect_with_connector(connector.clone())?
        }
        DaemonTarget::Local(profile) => {
            connect_profile(profile.clone(), client_name, client_version)?
        }
        DaemonTarget::Remote {
            host,
            port,
            expected_backend,
        } => connect_remote_endpoint(
            host.clone(),
            *port,
            expected_backend.clone(),
            client_name,
            client_version,
        )?,
        DaemonTarget::PairedTls {
            endpoints,
            port,
            server_pin,
            device_id,
            expected_backend,
            credentials_directory,
            user_override,
        } => ClientControl::connect_with_connector(Arc::new(PairedTlsConnector {
            endpoints: endpoints.clone(),
            port: *port,
            server_pin: server_pin.clone(),
            device_id: device_id.clone(),
            expected_backend: expected_backend.clone(),
            credentials_directory: credentials_directory.clone(),
            user_override: user_override.clone(),
            identity: ClientIdentity {
                name: client_name.to_owned(),
                version: client_version.to_owned(),
            },
        }))?,
    };
    let service = control.daemon_service_id()?;
    Ok(AdmittedConnection { control, service })
}
