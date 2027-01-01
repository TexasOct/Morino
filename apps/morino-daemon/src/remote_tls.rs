#![allow(clippy::type_complexity)]
//! Remote TLS 1.3 device pairing, always-on dual-engine discovery, parallel
//! host-level multi-transport pool, automatic `route_revision` broadcasting,
//! and mTLS device registry.
//!
//! Pairing and transport management operations require an authenticated local
//! Unix connection or an already-paired mTLS device (`can_manage_pairing`).
//! Per-device route queries/streams require an authenticated paired mTLS device.
use std::{
    borrow::Cow,
    collections::HashMap,
    ffi::CStr,
    fs::{self, OpenOptions},
    io,
    net::{IpAddr, Ipv4Addr, SocketAddr},
    os::unix::fs::{OpenOptionsExt, PermissionsExt},
    path::PathBuf,
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    },
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use base64::{Engine as _, engine::general_purpose::STANDARD};
use morino_protocol::{OperationRequest, Outcome};
use morino_quic::{DemuxUdpSocket, PairedQuicListener, StunSocketHandle};
use morino_relay::{
    HostP2pHubHandle, MAX_ACTIVE_RELAYS, RelayClientGrant, RelayEndpoint, RelayHostConfig,
    RelayHostControl, RelayHostStartOptions, RelayIncoming, RelayStatus, StandbyPolicy,
    compute_canonical_key, normalize_host_id,
    p2p::{P2pUdpSocket, UdpPacket, spawn_host_p2p_hub},
    start_relay_host_with_options,
};
use morino_transport::remote_tls::{
    AcceptedRemote, BoxedAsyncStream, RemoteAcceptor, RemoteServerIdentity, hex_encode, server,
};
use morino_wire::{
    WIRE_SCHEMA_VERSION,
    error::{WireBackendError, WireErrorCode},
    pairing::{
        PAIRING_DEFAULT_PORT, PAIRING_DISCOVERY_PORT, PAIRING_MAX_EXCHANGE_BYTES, PairWireRequest,
        PairWireResponse, PairingDiscoveryBeacon, PairingPayload, WireDeviceRouteBundle,
        WireDeviceRoutesGet, WireDirectRoute, WireDirectTransportSnapshot,
        WireHostTransportEntryStatus, WireHostTransportsSnapshot, WirePairedDevice, WirePairingAck,
        WirePairingDecide, WirePairingRelay, WirePairingRevoke, WirePairingRevokeResult,
        WirePairingServiceRequest, WirePairingSession, WirePairingStatus, WirePendingPair,
        WireRelayGrant, WireRelayGrantTarget, WireRelayProviderKind, WireRelayStatus,
        WireRouteEnrollment, WireTransportDirectSet, WireTransportRemove, WireTransportUpdate,
        WireTransportUpsert, WireTransportUpsertResult,
    },
};
use serde::{Deserialize, Serialize};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpListener,
    sync::{mpsc, mpsc::error::TrySendError, oneshot, watch},
    time::Instant,
};

use crate::{
    backend::state::DaemonState,
    ipc::outcome::{completed, failed},
};

mod config;
mod discovery;
#[cfg(test)]
mod tests;

use config::{HostTransportEntry, PersistedTransportConfigV2};
use discovery::DiscoveryHandle;

const PAIRING_TTL: Duration = Duration::from_secs(180);
const MAX_FAILED_CODE_ATTEMPTS: u8 = 3;
const MAX_PAIRING_CSR_BYTES: usize = 2048;
const PAIR_IO_TIMEOUT: Duration = Duration::from_secs(10);
const RELAY_PREFLIGHT_TIMEOUT: Duration = Duration::from_secs(6);
const RELAY_PREFLIGHT_POLL: Duration = Duration::from_millis(50);
const TRANSPORT_TEARDOWN_GRACE: Duration = Duration::from_millis(1500);
const LAN_IP_POLL_INTERVAL: Duration = Duration::from_secs(10);
const DEVICES_FILE: &str = "devices.json";

/// Host-side control handle held on `DaemonState`.
#[derive(Clone)]
pub(crate) struct Control {
    tx: mpsc::Sender<Request>,
    route_revision: watch::Receiver<u64>,
}

impl Control {
    fn submit<T>(
        &self,
        make: impl FnOnce(oneshot::Sender<Result<T, WireBackendError>>) -> Request,
    ) -> Result<T, WireBackendError> {
        let (reply, receipt) = oneshot::channel();
        self.tx.try_send(make(reply)).map_err(|error| match error {
            TrySendError::Full(_) => {
                WireBackendError::new(WireErrorCode::Busy, "pairing service is busy")
            }
            TrySendError::Closed(_) => unavailable(),
        })?;
        receipt.blocking_recv().map_err(|_| unavailable())?
    }

    pub(crate) fn current_route_revision(&self) -> u64 {
        *self.route_revision.borrow()
    }

    pub(crate) fn subscribe_route_revision(&self) -> watch::Receiver<u64> {
        self.route_revision.clone()
    }

    pub(crate) fn device_routes(
        &self,
        device_id: String,
    ) -> Result<WireDeviceRouteBundle, WireBackendError> {
        self.submit(|reply| Request::DeviceRoutesGet { device_id, reply })
    }

    pub(crate) fn release_origin(&self, origin: u64) {
        let _ = self.tx.try_send(Request::ReleaseOrigin(origin));
    }
}

enum Request {
    Begin {
        origin: u64,
        reply: oneshot::Sender<Result<WirePairingSession, WireBackendError>>,
    },
    Status(oneshot::Sender<Result<WirePairingStatus, WireBackendError>>),
    Decide {
        origin: u64,
        request_id: String,
        approve: bool,
        reply: oneshot::Sender<Result<WirePairingAck, WireBackendError>>,
    },
    Cancel {
        origin: u64,
        reply: oneshot::Sender<Result<WirePairingAck, WireBackendError>>,
    },
    Revoke {
        device_id: String,
        reply: oneshot::Sender<Result<WirePairingRevokeResult, WireBackendError>>,
    },
    TransportsGet {
        reply: oneshot::Sender<Result<WireHostTransportsSnapshot, WireBackendError>>,
    },
    TransportDirectSet {
        request: WireTransportDirectSet,
        reply: oneshot::Sender<Result<WireHostTransportsSnapshot, WireBackendError>>,
    },
    TransportUpsert {
        request: WireTransportUpsert,
        reply: oneshot::Sender<Result<WireTransportUpsertResult, WireBackendError>>,
    },
    FinishTransportUpsert {
        entry: HostTransportEntry,
        relay_host: Arc<dyn RelayHostControl>,
        relay_incoming: RelayIncoming,
        standby_cap: u8,
        reply: oneshot::Sender<Result<WireTransportUpsertResult, WireBackendError>>,
    },
    TransportUpdate {
        request: WireTransportUpdate,
        reply: oneshot::Sender<Result<WireHostTransportsSnapshot, WireBackendError>>,
    },
    TransportRemove {
        endpoint_id: String,
        reply: oneshot::Sender<Result<WireHostTransportsSnapshot, WireBackendError>>,
    },
    DeviceRoutesGet {
        device_id: String,
        reply: oneshot::Sender<Result<WireDeviceRouteBundle, WireBackendError>>,
    },
    ReleaseOrigin(u64),
    SubmitPair {
        request: PairWireRequest,
        reply: oneshot::Sender<PairWireResponse>,
    },
}

struct PendingTeardown {
    _relay_host: Option<Arc<dyn RelayHostControl>>,
    forwarder: Option<tokio::task::JoinHandle<()>>,
}

impl PendingTeardown {
    fn finish(self) {
        if let Some(task) = self.forwarder {
            task.abort();
        }
    }
}

struct ActiveRelay {
    entry: HostTransportEntry,
    standby_cap: u8,
    host: Arc<dyn RelayHostControl>,
    forwarder: tokio::task::JoinHandle<()>,
    attached_p2p: bool,
}

struct StunHandleAdapter(StunSocketHandle);

impl P2pUdpSocket for StunHandleAdapter {
    fn local_addr(&self) -> SocketAddr {
        self.0.local_addr()
    }

    fn send_to<'a>(
        &'a self,
        data: &'a [u8],
        to: SocketAddr,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = io::Result<usize>> + Send + 'a>> {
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

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct PersistedDevices {
    #[serde(default)]
    port: u16,
    #[serde(default)]
    devices: Vec<PersistedDevice>,
    #[serde(default)]
    revoked_device_ids: Vec<String>,
}

/// Pure identity trust record (zero transport/protocol binding fields).
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct PersistedDevice {
    device_id: String,
    device_name: String,
    fingerprint: String,
    paired_at_unix: u64,
}

struct DeviceEntry {
    record: PersistedDevice,
    stop: watch::Sender<bool>,
    connections: Arc<AtomicUsize>,
}

struct ActivePairingSession {
    owner_origin: u64,
    session_id: String,
    token: String,
    code: String,
    pair_uri: String,
    port: u16,
    endpoints: Vec<String>,
    pin: String,
    host_name: String,
    bootstrap_relays: Vec<String>,
    expires_at: Instant,
    failed_attempts: u8,
}

impl ActivePairingSession {
    fn to_wire(&self, now: Instant) -> WirePairingSession {
        WirePairingSession {
            schema: WIRE_SCHEMA_VERSION,
            session_id: self.session_id.clone(),
            code: self.code.clone(),
            pair_uri: self.pair_uri.clone(),
            port: self.port,
            endpoints: self.endpoints.clone(),
            pin: self.pin.clone(),
            host_name: self.host_name.clone(),
            expires_in_secs: self.expires_at.saturating_duration_since(now).as_secs(),
            bootstrap_relays: self.bootstrap_relays.clone(),
        }
    }
}

struct PendingPair {
    request_id: String,
    device_name: String,
    verification_code: String,
    csr_der: Vec<u8>,
    reply: oneshot::Sender<PairWireResponse>,
}

/// Incoming stream accepted on direct TCP, LAN QUIC, P2P QUIC, or any active relay.
pub(crate) struct IncomingPeer(IncomingPeerKind);

enum IncomingPeerKind {
    Tls {
        socket: BoxedAsyncStream,
        acceptor: RemoteAcceptor,
        control: mpsc::Sender<Request>,
        device_registry: DeviceLookup,
        stop: watch::Receiver<bool>,
    },
    QuicStream {
        stream: BoxedAsyncStream,
        device_id: String,
        device_stop: watch::Receiver<bool>,
        guard: ConnGuard,
    },
}

#[derive(Clone, Default)]
struct DeviceLookup(Arc<Mutex<HashMap<String, (String, watch::Sender<bool>, Arc<AtomicUsize>)>>>);

impl DeviceLookup {
    fn sync(&self, devices: &HashMap<String, DeviceEntry>) {
        let mut map = self.0.lock().unwrap_or_else(|p| p.into_inner());
        map.clear();
        for entry in devices.values() {
            map.insert(
                entry.record.fingerprint.clone(),
                (
                    entry.record.device_id.clone(),
                    entry.stop.clone(),
                    entry.connections.clone(),
                ),
            );
        }
    }

    pub(crate) fn admit(
        &self,
        fingerprint: &str,
    ) -> Option<(String, watch::Receiver<bool>, ConnGuard)> {
        let map = self.0.lock().unwrap_or_else(|p| p.into_inner());
        let (device_id, stop, connections) = map.get(fingerprint)?;
        if *stop.borrow() {
            return None;
        }
        connections.fetch_add(1, Ordering::Relaxed);
        Some((
            device_id.clone(),
            stop.subscribe(),
            ConnGuard(connections.clone()),
        ))
    }
}

pub(crate) struct ConnGuard(Arc<AtomicUsize>);

impl Drop for ConnGuard {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::Relaxed);
    }
}

impl IncomingPeer {
    pub(crate) async fn handshake(
        self,
    ) -> Option<(BoxedAsyncStream, watch::Receiver<bool>, ConnGuard, String)> {
        match self.0 {
            IncomingPeerKind::QuicStream {
                stream,
                device_id,
                device_stop,
                guard,
            } => Some((stream, device_stop, guard, device_id)),
            IncomingPeerKind::Tls {
                socket,
                acceptor,
                control,
                device_registry,
                mut stop,
            } => {
                let accepted = tokio::select! {
                    biased;
                    () = async { let _ = stop.wait_for(|v| *v).await; } => return None,
                    result = acceptor.accept_stream(socket) => match result {
                        Ok(accepted) => accepted,
                        Err(_) => return None,
                    }
                };
                match accepted {
                    AcceptedRemote::Business {
                        stream,
                        client_fingerprint,
                    } => {
                        let (device_id, device_stop, guard) =
                            device_registry.admit(&client_fingerprint)?;
                        Some((Box::new(stream), device_stop, guard, device_id))
                    }
                    AcceptedRemote::Pairing { stream } => {
                        tokio::spawn(async move {
                            serve_pairing_stream(stream, control).await;
                        });
                        None
                    }
                }
            }
        }
    }
}

async fn serve_pairing_stream(
    mut stream: server::TlsStream<BoxedAsyncStream>,
    control: mpsc::Sender<Request>,
) {
    let read_result = tokio::time::timeout(PAIR_IO_TIMEOUT, async {
        let mut len_buf = [0u8; 4];
        stream.read_exact(&mut len_buf).await?;
        let len = u32::from_be_bytes(len_buf) as usize;
        if len == 0 || len > PAIRING_MAX_EXCHANGE_BYTES {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "invalid pairing request size",
            ));
        }
        let mut buf = vec![0u8; len];
        stream.read_exact(&mut buf).await?;
        serde_json::from_slice::<PairWireRequest>(&buf)
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "invalid pairing payload"))
    })
    .await;

    let request = match read_result {
        Ok(Ok(req)) => req,
        _ => {
            let _ = write_pair_response(
                &mut stream,
                &PairWireResponse::Rejected {
                    reason: "Invalid pairing request".into(),
                },
            )
            .await;
            return;
        }
    };
    let (reply, rx) = oneshot::channel();
    if control
        .send(Request::SubmitPair { request, reply })
        .await
        .is_err()
    {
        let _ = write_pair_response(
            &mut stream,
            &PairWireResponse::Rejected {
                reason: "Host pairing service unavailable".into(),
            },
        )
        .await;
        return;
    }
    let response = match tokio::time::timeout(PAIRING_TTL, rx).await {
        Ok(Ok(response)) => response,
        _ => PairWireResponse::Rejected {
            reason: "Pairing request timed out".into(),
        },
    };
    let _ = write_pair_response(&mut stream, &response).await;
}

async fn write_pair_response(
    stream: &mut server::TlsStream<BoxedAsyncStream>,
    response: &PairWireResponse,
) -> io::Result<()> {
    let bytes = serde_json::to_vec(response).map_err(io::Error::other)?;
    let len = (bytes.len() as u32).to_be_bytes();
    tokio::time::timeout(PAIR_IO_TIMEOUT, async {
        stream.write_all(&len).await?;
        stream.write_all(&bytes).await?;
        stream.flush().await
    })
    .await?
}

pub(crate) struct Service {
    dir: PathBuf,
    backend_id: String,
    host_name_fn: Arc<dyn Fn() -> String + Send + Sync>,
    control_tx: mpsc::Sender<Request>,
    requests: mpsc::Receiver<Request>,
    identity: Option<Arc<RemoteServerIdentity>>,
    saved_port: u16,
    direct_tcp_listener: Option<TcpListener>,
    lan_quic_listener: Option<PairedQuicListener>,
    lan_listener_stop: watch::Sender<bool>,
    p2p_quic_listener: Option<PairedQuicListener>,
    p2p_listener_stop: watch::Sender<bool>,
    p2p_hub: Option<HostP2pHubHandle>,
    quic_streams_tx: mpsc::Sender<IncomingPeer>,
    quic_streams_rx: mpsc::Receiver<IncomingPeer>,
    relay_incoming_tx: mpsc::Sender<BoxedAsyncStream>,
    relay_incoming_rx: mpsc::Receiver<BoxedAsyncStream>,
    discovery: Option<DiscoveryHandle>,
    listener_port: u16,
    accept_after: Instant,
    restore_retry_at: Option<Instant>,
    last_lan_ips: Vec<String>,
    devices: HashMap<String, DeviceEntry>,
    revoked_device_ids: Vec<String>,
    device_lookup: DeviceLookup,
    relay_config_override: Option<HostTransportEntry>,
    transport: PersistedTransportConfigV2,
    transport_loaded: bool,
    route_revision_tx: watch::Sender<u64>,
    pending_teardowns: Vec<(Instant, PendingTeardown)>,
    active_relays: HashMap<String, ActiveRelay>,
    active_session: Option<ActivePairingSession>,
    pending: Option<PendingPair>,
}

impl Service {
    pub(crate) fn new(
        dir: PathBuf,
        backend_id: String,
        host_name_fn: Arc<dyn Fn() -> String + Send + Sync>,
    ) -> (Control, Self) {
        let (tx, rx) = mpsc::channel(32);
        let (quic_streams_tx, quic_streams_rx) = mpsc::channel(128);
        let (relay_incoming_tx, relay_incoming_rx) = mpsc::channel(128);
        let (route_revision_tx, route_revision_rx) = watch::channel(1u64);
        let service = Self {
            dir,
            backend_id,
            host_name_fn,
            control_tx: tx.clone(),
            requests: rx,
            identity: None,
            saved_port: 0,
            direct_tcp_listener: None,
            lan_quic_listener: None,
            lan_listener_stop: watch::channel(false).0,
            p2p_quic_listener: None,
            p2p_listener_stop: watch::channel(false).0,
            p2p_hub: None,
            quic_streams_tx,
            quic_streams_rx,
            relay_incoming_tx,
            relay_incoming_rx,
            discovery: None,
            listener_port: 0,
            accept_after: Instant::now(),
            restore_retry_at: None,
            last_lan_ips: Vec::new(),
            devices: HashMap::new(),
            revoked_device_ids: Vec::new(),
            device_lookup: DeviceLookup::default(),
            relay_config_override: None,
            transport: PersistedTransportConfigV2::default(),
            transport_loaded: false,
            route_revision_tx,
            pending_teardowns: Vec::new(),
            active_relays: HashMap::new(),
            active_session: None,
            pending: None,
        };
        (
            Control {
                tx,
                route_revision: route_revision_rx,
            },
            service,
        )
    }

    pub(crate) fn restore(&mut self) {
        self.ensure_transport_loaded();
        if let Err(error) = self.load_devices() {
            eprintln!("could not load paired devices: {error}");
            return;
        }
        if let Err(error) = self.reconcile_transports() {
            eprintln!("could not restore remote transports: {error}; retrying");
            self.restore_retry_at = Some(Instant::now() + Duration::from_secs(2));
        } else {
            self.restore_retry_at = None;
        }
    }

    pub(crate) async fn next(&mut self) -> Option<IncomingPeer> {
        let expiry = self.active_session.as_ref().map(|s| s.expires_at);
        let teardown_at = self.pending_teardowns.iter().map(|(at, _)| *at).min();
        let retry_restore = self.restore_retry_at;
        let check_lan_ip = self.transport.direct.enabled && self.direct_tcp_listener.is_some();
        tokio::select! {
            biased;
            Some(request) = self.requests.recv() => {
                self.apply(request);
                None
            }
            () = async {
                match teardown_at {
                    Some(at) => tokio::time::sleep_until(at).await,
                    None => std::future::pending().await,
                }
            }, if teardown_at.is_some() => {
                let now = Instant::now();
                let mut ready = Vec::new();
                let mut keep = Vec::new();
                for item in self.pending_teardowns.drain(..) {
                    if item.0 <= now {
                        ready.push(item.1);
                    } else {
                        keep.push(item);
                    }
                }
                self.pending_teardowns = keep;
                for item in ready {
                    item.finish();
                }
                None
            }
            () = async {
                match expiry {
                    Some(at) => tokio::time::sleep_until(at).await,
                    None => std::future::pending().await,
                }
            }, if expiry.is_some() => {
                self.expire_session("Pairing expired");
                None
            }
            () = async {
                match retry_restore {
                    Some(at) => tokio::time::sleep_until(at).await,
                    None => std::future::pending().await,
                }
            }, if retry_restore.is_some() => {
                if let Err(error) = self.reconcile_transports() {
                    eprintln!("remote transport restore retry failed: {error}");
                    self.restore_retry_at = Some(Instant::now() + Duration::from_secs(2));
                } else {
                    self.restore_retry_at = None;
                }
                None
            }
            () = tokio::time::sleep(LAN_IP_POLL_INTERVAL), if check_lan_ip => {
                self.check_lan_ip_change();
                None
            }
            socket = async {
                let listener = self.direct_tcp_listener.as_ref().expect("listener active");
                if self.accept_after > Instant::now() {
                    tokio::time::sleep_until(self.accept_after).await;
                }
                listener.accept().await
            }, if self.direct_tcp_listener.is_some() => {
                match (socket, self.identity.as_ref()) {
                    (Ok((socket, _)), Some(identity)) => {
                        morino_transport::remote_tls::configure_tcp_keepalive(&socket);
                        Some(IncomingPeer(IncomingPeerKind::Tls {
                            socket: Box::new(socket),
                            acceptor: identity.acceptor(),
                            control: self.control_tx.clone(),
                            device_registry: self.device_lookup.clone(),
                            stop: self.lan_listener_stop.subscribe(),
                        }))
                    }
                    (Err(error), _) => {
                        eprintln!("remote TLS accept failed: {error}");
                        self.accept_after = Instant::now() + Duration::from_secs(1);
                        None
                    }
                    _ => None,
                }
            }
            quic_incoming = async {
                self.lan_quic_listener.as_ref().expect("lan quic active").accept().await
            }, if self.lan_quic_listener.is_some() => {
                if let Some(incoming) = quic_incoming {
                    Self::spawn_quic_accept(
                        incoming,
                        self.device_lookup.clone(),
                        self.quic_streams_tx.clone(),
                        self.lan_listener_stop.subscribe(),
                    );
                } else {
                    self.lan_quic_listener = None;
                }
                None
            }
            p2p_incoming = async {
                self.p2p_quic_listener.as_ref().expect("p2p quic active").accept().await
            }, if self.p2p_quic_listener.is_some() => {
                if let Some(incoming) = p2p_incoming {
                    Self::spawn_quic_accept(
                        incoming,
                        self.device_lookup.clone(),
                        self.quic_streams_tx.clone(),
                        self.p2p_listener_stop.subscribe(),
                    );
                } else {
                    self.p2p_quic_listener = None;
                }
                None
            }
            Some(peer) = self.quic_streams_rx.recv() => Some(peer),
            Some(stream) = self.relay_incoming_rx.recv() => {
                self.identity.as_ref().map(|identity| {
                    IncomingPeer(IncomingPeerKind::Tls {
                        socket: stream,
                        acceptor: identity.acceptor(),
                        control: self.control_tx.clone(),
                        device_registry: self.device_lookup.clone(),
                        stop: self.lan_listener_stop.subscribe(),
                    })
                })
            }
            else => std::future::pending().await,
        }
    }

    fn spawn_quic_accept(
        incoming: morino_quic::IncomingQuicPeer,
        device_lookup: DeviceLookup,
        streams_tx: mpsc::Sender<IncomingPeer>,
        mut listener_stop: watch::Receiver<bool>,
    ) {
        tokio::spawn(async move {
            let conn = tokio::select! {
                biased;
                () = async { let _ = listener_stop.wait_for(|v| *v).await; } => return,
                result = incoming.handshake() => match result {
                    Ok(conn) => conn,
                    Err(_) => return,
                }
            };
            let fingerprint = conn.client_fingerprint().to_owned();
            let Some((_device_id, mut device_stop, _conn_guard)) =
                device_lookup.admit(&fingerprint)
            else {
                conn.close(4003, b"device revoked");
                return;
            };
            loop {
                tokio::select! {
                    biased;
                    () = async { let _ = listener_stop.wait_for(|v| *v).await; } => {
                        conn.close(0, b"host shutdown");
                        break;
                    }
                    () = async { let _ = device_stop.wait_for(|v| *v).await; } => {
                        conn.close(4003, b"device revoked");
                        break;
                    }
                    stream = conn.accept_bi() => match stream {
                        Ok(bidi) => {
                            let Some((device_id, stream_stop, guard)) =
                                device_lookup.admit(&fingerprint)
                            else {
                                conn.close(4003, b"device revoked");
                                break;
                            };
                            let peer = IncomingPeer(IncomingPeerKind::QuicStream {
                                stream: Box::new(bidi),
                                device_id,
                                device_stop: stream_stop,
                                guard,
                            });
                            if streams_tx.send(peer).await.is_err() {
                                break;
                            }
                        }
                        Err(_) => break,
                    }
                }
            }
        });
    }

    fn load_devices(&mut self) -> io::Result<()> {
        let path = self.dir.join(DEVICES_FILE);
        let bytes = match fs::read(&path) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
            Err(error) => return Err(error),
        };
        let persisted: PersistedDevices =
            serde_json::from_slice(&bytes).map_err(io::Error::other)?;
        self.saved_port = persisted.port;
        self.revoked_device_ids = persisted.revoked_device_ids;
        self.devices.clear();
        for record in persisted.devices {
            self.devices.insert(
                record.device_id.clone(),
                DeviceEntry {
                    record,
                    stop: watch::channel(false).0,
                    connections: Arc::new(AtomicUsize::new(0)),
                },
            );
        }
        self.device_lookup.sync(&self.devices);
        Ok(())
    }

    fn save_devices(&self) -> io::Result<()> {
        fs::create_dir_all(&self.dir)?;
        let _ = fs::set_permissions(&self.dir, PermissionsExt::from_mode(0o700));
        let mut devices: Vec<PersistedDevice> = self
            .devices
            .values()
            .map(|entry| entry.record.clone())
            .collect();
        devices.sort_by_key(|d| d.paired_at_unix);
        let persisted = PersistedDevices {
            port: if self.listener_port != 0 {
                self.listener_port
            } else {
                self.saved_port
            },
            devices,
            revoked_device_ids: self.revoked_device_ids.clone(),
        };
        let bytes = serde_json::to_vec_pretty(&persisted).map_err(io::Error::other)?;
        let tmp = self.dir.join("devices.json.tmp");
        let _ = fs::remove_file(&tmp);
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&tmp)?;
        io::Write::write_all(&mut file, &bytes)?;
        file.sync_all()?;
        drop(file);
        fs::rename(&tmp, self.dir.join(DEVICES_FILE))?;
        Ok(())
    }

    fn ensure_transport_loaded(&mut self) {
        if self.transport_loaded {
            return;
        }
        self.transport_loaded = true;
        let (loaded, migrated) = config::load_or_migrate(&self.dir);
        self.transport = loaded;
        self.route_revision_tx
            .send_replace(self.transport.route_revision);
        if migrated && let Err(error) = config::save(&self.dir, &self.transport) {
            eprintln!("could not persist migrated transport.json v2: {error}");
        }
    }

    fn bump_route_revision(&mut self, persist: bool) {
        self.transport.route_revision = self.transport.route_revision.saturating_add(1).max(1);
        self.route_revision_tx
            .send_replace(self.transport.route_revision);
        if persist && let Err(error) = config::save(&self.dir, &self.transport) {
            eprintln!("could not save transport config after revision bump: {error}");
        }
    }

    fn effective_entries(&self) -> Vec<HostTransportEntry> {
        let mut out = self.transport.transports.clone();
        if let Some(ov) = &self.relay_config_override
            && !out
                .iter()
                .any(|entry| entry.canonical_key == ov.canonical_key)
        {
            out.push(ov.clone());
        }
        if let Some(env_entry) = config::env_relay_entry()
            && !out
                .iter()
                .any(|entry| entry.canonical_key == env_entry.canonical_key)
        {
            out.push(env_entry);
        }
        out.sort_by(|a, b| (a.priority, &a.id).cmp(&(b.priority, &b.id)));
        out
    }

    fn standby_caps_for_entries(entries: &[HostTransportEntry]) -> HashMap<String, u8> {
        let mut out = HashMap::new();
        let mut auto_rank = 0usize;
        for entry in entries {
            if !entry.enabled || !matches!(entry.config, RelayHostConfig::MorinoRelay { .. }) {
                out.insert(entry.id.clone(), 0);
                continue;
            }
            let cap = match entry.standby_policy {
                StandbyPolicy::Disabled => 0,
                StandbyPolicy::Custom { cap } => cap.min(4),
                StandbyPolicy::Auto => {
                    let cap = if auto_rank < 2 { 2 } else { 0 };
                    auto_rank += 1;
                    cap
                }
            };
            out.insert(entry.id.clone(), cap);
        }
        out
    }

    fn effective_advertise_hosts(&self) -> (Vec<String>, bool) {
        if let Ok(raw) = std::env::var("MORINO_PAIR_ADVERTISE_HOSTS")
            && !raw.trim().is_empty()
        {
            return (parse_advertise_list(&raw), true);
        }
        (self.transport.direct.advertise_hosts.clone(), false)
    }

    fn ensure_identity(&mut self) -> io::Result<Arc<RemoteServerIdentity>> {
        if let Some(existing) = &self.identity {
            return Ok(existing.clone());
        }
        let loaded = Arc::new(RemoteServerIdentity::load_or_generate(&self.dir)?);
        self.identity = Some(loaded.clone());
        Ok(loaded)
    }

    fn ensure_direct_listener(&mut self) -> io::Result<(Arc<RemoteServerIdentity>, u16)> {
        let identity = self.ensure_identity()?;
        if self.direct_tcp_listener.is_some() && self.listener_port != 0 {
            self.refresh_discovery();
            return Ok((identity, self.listener_port));
        }
        let std_listener = bind_remote_listener(self.saved_port, !self.devices.is_empty())?;
        let local_addr = std_listener.local_addr()?;
        let port = local_addr.port();
        std_listener.set_nonblocking(true)?;
        self.direct_tcp_listener = Some(TcpListener::from_std(std_listener)?);
        self.listener_port = port;
        self.saved_port = port;
        self.lan_listener_stop = watch::channel(false).0;
        self.accept_after = Instant::now();
        if self.lan_quic_listener.is_none() {
            match PairedQuicListener::bind(
                local_addr,
                identity.server_cert_der(),
                identity.server_key_der(),
                identity.ca_cert_der(),
            ) {
                Ok(quic) => self.lan_quic_listener = Some(quic),
                Err(error) => {
                    eprintln!("could not start LAN QUIC listener on {local_addr}: {error}");
                }
            }
        }
        self.last_lan_ips = collect_raw_lan_ipv4s();
        self.refresh_discovery();
        Ok((identity, port))
    }

    fn stop_direct_listener(&mut self) {
        self.direct_tcp_listener = None;
        self.lan_listener_stop.send_replace(true);
        if let Some(quic) = self.lan_quic_listener.take() {
            quic.close();
        }
        self.discovery = None;
        self.listener_port = 0;
    }

    fn ensure_p2p_hub(&mut self, identity: &RemoteServerIdentity) -> Option<HostP2pHubHandle> {
        if let Some(hub) = &self.p2p_hub {
            return Some(hub.clone());
        }
        let bind_addr = SocketAddr::new(IpAddr::V4(Ipv4Addr::UNSPECIFIED), 0);
        let (demux_socket, stun_handle) = match DemuxUdpSocket::bind(bind_addr) {
            Ok(pair) => pair,
            Err(error) => {
                eprintln!("could not bind shared relay P2P UDP socket: {error}");
                return None;
            }
        };
        let quic_listener = match PairedQuicListener::bind_abstract_socket(
            demux_socket,
            identity.server_cert_der(),
            identity.server_key_der(),
            identity.ca_cert_der(),
        ) {
            Ok(listener) => listener,
            Err(error) => {
                eprintln!("could not start shared relay P2P QUIC listener: {error}");
                return None;
            }
        };
        let (hub, _task) = spawn_host_p2p_hub(StunHandleAdapter(stun_handle));
        self.p2p_listener_stop = watch::channel(false).0;
        self.p2p_quic_listener = Some(quic_listener);
        self.p2p_hub = Some(hub.clone());
        Some(hub)
    }

    fn stop_p2p_hub_if_unused(&mut self) {
        let any_p2p = self.active_relays.values().any(|r| r.attached_p2p);
        if !any_p2p {
            if let Some(hub) = self.p2p_hub.take() {
                hub.shutdown();
            }
            self.p2p_listener_stop.send_replace(true);
            if let Some(quic) = self.p2p_quic_listener.take() {
                quic.close();
            }
        }
    }

    fn spawn_relay_forwarder(&self, mut incoming: RelayIncoming) -> tokio::task::JoinHandle<()> {
        let tx = self.relay_incoming_tx.clone();
        tokio::spawn(async move {
            while let Some(stream) = incoming.accept().await {
                if tx.send(stream).await.is_err() {
                    break;
                }
            }
        })
    }

    fn reconcile_transports(&mut self) -> io::Result<()> {
        self.ensure_transport_loaded();
        let identity = self.ensure_identity()?;
        let need_direct = self.transport.direct.enabled || self.active_session.is_some();
        if need_direct {
            let _ = self.ensure_direct_listener()?;
        } else {
            self.stop_direct_listener();
        }

        let entries = self.effective_entries();
        let caps = Self::standby_caps_for_entries(&entries);
        let desired_ids: HashMap<String, &HostTransportEntry> = entries
            .iter()
            .filter(|entry| entry.enabled)
            .take(MAX_ACTIVE_RELAYS)
            .map(|entry| (entry.id.clone(), entry))
            .collect();

        // Remove disabled or deleted relays with graceful teardown.
        let remove_ids: Vec<String> = self
            .active_relays
            .keys()
            .filter(|id| !desired_ids.contains_key(*id))
            .cloned()
            .collect();
        for id in remove_ids {
            self.retire_active_relay(&id, true);
        }

        // Start newly enabled relays.
        let host_id = normalize_host_id(&identity.pin_hex())?;
        for (id, entry) in desired_ids {
            if self.active_relays.contains_key(&id) {
                continue;
            }
            let standby_cap = caps.get(&id).copied().unwrap_or(0);
            let options = RelayHostStartOptions {
                standby_cap,
                allow_p2p: entry.allow_p2p,
                listen_port: (self.listener_port != 0).then_some(self.listener_port),
            };
            match start_relay_host_with_options(
                entry.config.clone(),
                host_id.clone(),
                self.revoked_device_ids.clone(),
                options,
            ) {
                Ok((host, incoming)) => {
                    self.mount_active_relay(&identity, entry.clone(), standby_cap, host, incoming);
                }
                Err(error) => {
                    eprintln!("could not start relay transport {}: {error}", entry.id);
                }
            }
        }
        self.stop_p2p_hub_if_unused();
        Ok(())
    }

    fn mount_active_relay(
        &mut self,
        identity: &RemoteServerIdentity,
        entry: HostTransportEntry,
        standby_cap: u8,
        host: Arc<dyn RelayHostControl>,
        incoming: RelayIncoming,
    ) {
        let mut attached_p2p = false;
        if entry.allow_p2p
            && let Some(signaling) = host.take_p2p_signaling()
            && let Some(hub) = self.ensure_p2p_hub(identity)
        {
            hub.attach_relay(entry.id.clone(), signaling);
            attached_p2p = true;
        }
        let forwarder = self.spawn_relay_forwarder(incoming);
        self.active_relays.insert(
            entry.id.clone(),
            ActiveRelay {
                entry,
                standby_cap,
                host,
                forwarder,
                attached_p2p,
            },
        );
    }

    fn retire_active_relay(&mut self, endpoint_id: &str, grace: bool) {
        if let Some(active) = self.active_relays.remove(endpoint_id) {
            if active.attached_p2p
                && let Some(hub) = &self.p2p_hub
            {
                hub.detach_relay(endpoint_id.to_owned());
            }
            let teardown = PendingTeardown {
                _relay_host: Some(active.host),
                forwarder: Some(active.forwarder),
            };
            if grace {
                self.pending_teardowns
                    .push((Instant::now() + TRANSPORT_TEARDOWN_GRACE, teardown));
            } else {
                teardown.finish();
            }
        }
    }

    fn build_beacon(&self) -> PairingDiscoveryBeacon {
        let (advertise_hosts, env_managed) = self.effective_advertise_hosts();
        let endpoints = collect_ipv4_endpoints_with(env_managed, &advertise_hosts);
        let pin = self
            .identity
            .as_ref()
            .map(|id| id.pin_hex())
            .unwrap_or_default();
        let backend_short = self.backend_id.chars().take(12).collect::<String>();
        PairingDiscoveryBeacon {
            host_name: (self.host_name_fn)(),
            endpoints,
            port: self.listener_port,
            pin,
            pairing_active: self.active_session.is_some(),
            backend_id_short: (!backend_short.is_empty()).then_some(backend_short),
        }
    }

    fn refresh_discovery(&mut self) {
        if self.listener_port == 0 || self.identity.is_none() {
            self.discovery = None;
            return;
        }
        let beacon = self.build_beacon();
        if let Some(handle) = &mut self.discovery {
            handle.update(beacon);
        } else {
            self.discovery = Some(DiscoveryHandle::start(beacon));
        }
    }

    fn check_lan_ip_change(&mut self) {
        let current = collect_raw_lan_ipv4s();
        if current != self.last_lan_ips {
            self.last_lan_ips = current;
            self.bump_route_revision(false);
            self.refresh_discovery();
        }
    }

    fn transports_snapshot(&mut self) -> WireHostTransportsSnapshot {
        self.ensure_transport_loaded();
        let (advertise_hosts, direct_managed_by_env) = self.effective_advertise_hosts();
        let endpoints = collect_ipv4_endpoints_with(direct_managed_by_env, &advertise_hosts);
        let entries = self.effective_entries();
        let caps = Self::standby_caps_for_entries(&entries);
        let env_entry_id = config::env_relay_entry().map(|e| e.id);
        let mut out_entries = Vec::with_capacity(entries.len());
        for entry in entries {
            let managed_by_env = env_entry_id.as_deref() == Some(entry.id.as_str());
            let (provider, url, public_url, hostname, tailnet_id, secret_configured, enrollment) =
                match &entry.config {
                    RelayHostConfig::MorinoRelay {
                        url,
                        public_url,
                        secret,
                    } => (
                        WireRelayProviderKind::MorinoRelay,
                        Some(url.clone()),
                        public_url.clone(),
                        None,
                        None,
                        !secret.trim().is_empty(),
                        WireRouteEnrollment::Implicit,
                    ),
                    RelayHostConfig::Tailscale {
                        hostname,
                        tailnet_id,
                        auth_key,
                        ..
                    } => (
                        WireRelayProviderKind::Tailscale,
                        None,
                        None,
                        Some(hostname.clone()),
                        tailnet_id.clone(),
                        auth_key.as_ref().is_some_and(|k| !k.trim().is_empty()),
                        WireRouteEnrollment::UpstreamAuth {
                            network_label: "Tailscale".to_owned(),
                            upstream_url: Some(
                                morino_relay::tailscale::DEFAULT_TAILSCALE_AUTH_URL.to_owned(),
                            ),
                        },
                    ),
                };
            let status = if !entry.enabled {
                WireRelayStatus::Disabled
            } else {
                self.active_relays
                    .get(&entry.id)
                    .map(|active| relay_status_to_wire(active.host.status()))
                    .unwrap_or(WireRelayStatus::Disabled)
            };
            let (needs_host_auth, host_auth_url) = match &status {
                WireRelayStatus::NeedsAuth { auth_url } => (true, Some(auth_url.clone())),
                _ => (false, None),
            };
            let standby_cap = self
                .active_relays
                .get(&entry.id)
                .map(|active| active.standby_cap)
                .or_else(|| caps.get(&entry.id).copied())
                .unwrap_or(0);
            out_entries.push(WireHostTransportEntryStatus {
                id: entry.id,
                canonical_key_short: config::short_canonical_key(&entry.canonical_key),
                label: entry.label,
                provider,
                enabled: entry.enabled,
                allow_p2p: entry.allow_p2p,
                priority: entry.priority,
                standby_policy: config::model_standby_to_wire(entry.standby_policy),
                standby_cap,
                managed_by_env,
                secret_configured,
                url,
                public_url,
                hostname,
                tailnet_id,
                needs_host_auth,
                host_auth_url,
                enrollment,
                status,
            });
        }
        WireHostTransportsSnapshot {
            schema: WIRE_SCHEMA_VERSION,
            route_revision: self.transport.route_revision,
            direct: WireDirectTransportSnapshot {
                enabled: self.transport.direct.enabled,
                listening_port: (self.listener_port != 0).then_some(self.listener_port),
                endpoints,
                advertise_hosts,
                managed_by_env: direct_managed_by_env,
                discovery_active: self.discovery.is_some(),
                discovery_mdns: self.discovery.as_ref().is_some_and(|d| d.mdns_active),
                discovery_udp_port: self
                    .discovery
                    .as_ref()
                    .map(|d| d.udp_port)
                    .unwrap_or(PAIRING_DISCOVERY_PORT),
            },
            transports: out_entries,
            paired_device_count: self.devices.len() as u32,
        }
    }

    fn build_device_route_bundle(&mut self, device_id: &str) -> WireDeviceRouteBundle {
        self.ensure_transport_loaded();
        let direct = if self.transport.direct.enabled && self.listener_port != 0 {
            let (adv, env_managed) = self.effective_advertise_hosts();
            Some(WireDirectRoute {
                endpoints: collect_ipv4_endpoints_with(env_managed, &adv),
                port: self.listener_port,
            })
        } else {
            None
        };
        let mut relays = Vec::new();
        for active in self.active_relays.values() {
            if !active.entry.enabled {
                continue;
            }
            if let Ok(grant) = active.host.mint_client_grant(device_id) {
                relays.push(relay_grant_to_wire(&active.entry, grant));
            }
        }
        relays.sort_by(|a, b| (a.priority, &a.endpoint_id).cmp(&(b.priority, &b.endpoint_id)));
        WireDeviceRouteBundle {
            schema: WIRE_SCHEMA_VERSION,
            device_id: device_id.to_owned(),
            route_revision: self.transport.route_revision,
            direct,
            relays,
        }
    }

    fn clear_active_session(&mut self, reason: &str) {
        let had = self.active_session.take().is_some();
        if let Some(pending) = self.pending.take() {
            let _ = pending.reply.send(PairWireResponse::Rejected {
                reason: reason.to_owned(),
            });
        }
        if had {
            self.refresh_discovery();
        }
    }

    fn expire_session(&mut self, reason: &str) {
        self.clear_active_session(reason);
        if self.active_session.is_none() && !self.transport.direct.enabled {
            self.stop_direct_listener();
        }
    }

    fn prune_expired_and_closed(&mut self, now: Instant) {
        if self
            .active_session
            .as_ref()
            .is_some_and(|session| session.expires_at <= now)
        {
            self.expire_session("Pairing expired");
        }
        if self
            .pending
            .as_ref()
            .is_some_and(|pending| pending.reply.is_closed())
        {
            self.pending = None;
        }
    }

    fn apply(&mut self, request: Request) {
        match request {
            Request::Begin { origin, reply } => {
                let _ = reply.send(self.begin(origin));
            }
            Request::Status(reply) => {
                let _ = reply.send(Ok(self.status()));
            }
            Request::Decide {
                origin,
                request_id,
                approve,
                reply,
            } => {
                let _ = reply.send(self.decide(origin, &request_id, approve));
            }
            Request::Cancel { origin, reply } => {
                let _ = reply.send(self.cancel(origin));
            }
            Request::Revoke { device_id, reply } => {
                let _ = reply.send(self.revoke(&device_id));
            }
            Request::TransportsGet { reply } => {
                let _ = reply.send(Ok(self.transports_snapshot()));
            }
            Request::TransportDirectSet { request, reply } => {
                let _ = reply.send(self.transport_direct_set(request));
            }
            Request::TransportUpsert { request, reply } => {
                self.start_transport_upsert(request, reply);
            }
            Request::FinishTransportUpsert {
                entry,
                relay_host,
                relay_incoming,
                standby_cap,
                reply,
            } => {
                let _ = reply.send(self.finish_transport_upsert(
                    entry,
                    relay_host,
                    relay_incoming,
                    standby_cap,
                ));
            }
            Request::TransportUpdate { request, reply } => {
                let _ = reply.send(self.transport_update(request));
            }
            Request::TransportRemove { endpoint_id, reply } => {
                let _ = reply.send(self.transport_remove(&endpoint_id));
            }
            Request::DeviceRoutesGet { device_id, reply } => {
                let _ = reply.send(Ok(self.build_device_route_bundle(&device_id)));
            }
            Request::ReleaseOrigin(origin) => {
                if self
                    .active_session
                    .as_ref()
                    .is_some_and(|session| session.owner_origin == origin)
                {
                    self.expire_session("Pairing owner disconnected");
                }
            }
            Request::SubmitPair { request, reply } => {
                self.submit_pair(request, reply);
            }
        }
    }

    fn cancel(&mut self, origin: u64) -> Result<WirePairingAck, WireBackendError> {
        self.prune_expired_and_closed(Instant::now());
        if let Some(session) = &self.active_session
            && session.owner_origin != origin
        {
            return Err(WireBackendError::new(
                WireErrorCode::Denied,
                "active pairing session belongs to another client",
            ));
        }
        self.expire_session("Pairing canceled");
        Ok(WirePairingAck {
            schema: WIRE_SCHEMA_VERSION,
            ok: true,
        })
    }

    fn begin(&mut self, origin: u64) -> Result<WirePairingSession, WireBackendError> {
        self.prune_expired_and_closed(Instant::now());
        if self
            .active_session
            .as_ref()
            .is_some_and(|session| session.owner_origin != origin)
        {
            return Err(WireBackendError::new(
                WireErrorCode::Busy,
                "another client already owns the active pairing session",
            ));
        }
        self.expire_session("Replaced by a newer pairing session");
        self.ensure_transport_loaded();
        let _ = self.reconcile_transports();

        let session_id = random_hex(12).map_err(|_| unavailable())?;
        let token = random_hex(16).map_err(|_| unavailable())?;
        let code = random_six_digits().map_err(|_| unavailable())?;
        let host_name = (self.host_name_fn)();

        let (identity, port) = self.ensure_direct_listener().map_err(|error| {
            eprintln!("could not start direct pairing listener: {error}");
            WireBackendError::new(
                WireErrorCode::WriteFailed,
                "could not start direct pairing listener",
            )
        })?;
        let (adv, env_managed) = self.effective_advertise_hosts();
        let endpoints = if self.transport.direct.enabled || self.active_relays.is_empty() {
            collect_ipv4_endpoints_with(env_managed, &adv)
        } else {
            Vec::new()
        };
        let advertised_port = if endpoints.is_empty() { 0 } else { port };

        // Pick up to 2 connected Morino Relays for sparse QR bootstrap.
        let mut relay_candidates: Vec<&ActiveRelay> = self
            .active_relays
            .values()
            .filter(|active| {
                active.entry.enabled
                    && matches!(active.entry.config, RelayHostConfig::MorinoRelay { .. })
                    && matches!(active.host.status(), RelayStatus::Connected { .. })
            })
            .collect();
        relay_candidates
            .sort_by(|a, b| (a.entry.priority, &a.entry.id).cmp(&(b.entry.priority, &b.entry.id)));
        let mut relays = Vec::new();
        let mut bootstrap_relays = Vec::new();
        for active in relay_candidates.into_iter().take(2) {
            if let Ok(ep) = active
                .host
                .mint_pairing_endpoint(&session_id, PAIRING_TTL.as_secs())
            {
                relays.push(relay_endpoint_to_wire(ep));
                bootstrap_relays.push(active.entry.label.clone());
            }
        }

        let pin = identity.pin_hex();
        let payload = PairingPayload {
            v: 1,
            name: host_name.clone(),
            endpoints: endpoints.clone(),
            port: advertised_port,
            pin: pin.clone(),
            token: token.clone(),
            code: code.clone(),
            relays,
            relay: None,
        };
        let pair_uri = payload.encode_uri();
        let now = Instant::now();
        let session = ActivePairingSession {
            owner_origin: origin,
            session_id,
            token,
            code,
            pair_uri,
            port: advertised_port,
            endpoints,
            pin,
            host_name,
            bootstrap_relays,
            expires_at: now + PAIRING_TTL,
            failed_attempts: 0,
        };
        let wire = session.to_wire(now);
        self.active_session = Some(session);
        self.refresh_discovery();
        Ok(wire)
    }

    fn transport_direct_set(
        &mut self,
        request: WireTransportDirectSet,
    ) -> Result<WireHostTransportsSnapshot, WireBackendError> {
        self.ensure_transport_loaded();
        let (current_adv, env_managed) = self.effective_advertise_hosts();
        if let Some(enabled) = request.enabled {
            self.transport.direct.enabled = enabled;
        }
        if let Some(raw_hosts) = request.advertise_hosts {
            let clean = validate_advertise_hosts(&raw_hosts).map_err(WireBackendError::invalid)?;
            if env_managed && clean != current_adv {
                return Err(WireBackendError::new(
                    WireErrorCode::Denied,
                    "advertise hosts are managed by MORINO_PAIR_ADVERTISE_HOSTS",
                ));
            }
            if !env_managed {
                self.transport.direct.advertise_hosts = clean;
            }
        }
        self.bump_route_revision(true);
        let _ = self.reconcile_transports();
        Ok(self.transports_snapshot())
    }

    fn start_transport_upsert(
        &mut self,
        request: WireTransportUpsert,
        reply: oneshot::Sender<Result<WireTransportUpsertResult, WireBackendError>>,
    ) {
        self.ensure_transport_loaded();
        let (model_cfg, allow_p2p) = match config::config_from_wire(request.config, &self.dir) {
            Ok(pair) => pair,
            Err(message) => {
                let _ = reply.send(Err(WireBackendError::invalid(message)));
                return;
            }
        };
        let canonical_key = match compute_canonical_key(&model_cfg) {
            Ok(key) => key,
            Err(error) => {
                let _ = reply.send(Err(WireBackendError::invalid(error.to_string())));
                return;
            }
        };
        // Dedup hit: reuse existing endpoint_id instead of adding a duplicate entry/socket.
        if let Some(idx) = self
            .transport
            .transports
            .iter()
            .position(|entry| entry.canonical_key == canonical_key)
        {
            let endpoint_id = self.transport.transports[idx].id.clone();
            if !request.label.trim().is_empty() {
                self.transport.transports[idx].label = request.label.trim().to_owned();
            }
            self.transport.transports[idx].enabled = request.enabled;
            self.transport.transports[idx].allow_p2p = allow_p2p;
            if let Some(priority) = request.priority {
                self.transport.transports[idx].priority = priority;
            }
            self.transport.transports[idx].standby_policy =
                config::wire_standby_to_model(request.standby_policy);
            self.bump_route_revision(true);
            let _ = self.reconcile_transports();
            let _ = reply.send(Ok(WireTransportUpsertResult {
                schema: WIRE_SCHEMA_VERSION,
                endpoint_id,
                reused: true,
                transports: self.transports_snapshot(),
            }));
            return;
        }
        // Env entry dedup hit.
        if let Some(env_entry) = config::env_relay_entry()
            && env_entry.canonical_key == canonical_key
        {
            let _ = reply.send(Ok(WireTransportUpsertResult {
                schema: WIRE_SCHEMA_VERSION,
                endpoint_id: env_entry.id,
                reused: true,
                transports: self.transports_snapshot(),
            }));
            return;
        }

        let env_entry = config::env_relay_entry();
        if let Err(msg) = config::check_capacity_for_new_entry(
            &self.transport.transports,
            env_entry.as_ref(),
            request.enabled,
        ) {
            let _ = reply.send(Err(WireBackendError::new(WireErrorCode::Rejected, msg)));
            return;
        }

        let endpoint_id = config::allocate_endpoint_id(&self.transport.transports, &model_cfg);
        let label = if request.label.trim().is_empty() {
            config::default_label_for_config(&model_cfg)
        } else {
            request.label.trim().to_owned()
        };
        let priority = request
            .priority
            .unwrap_or_else(|| (self.transport.transports.len() as u16 + 1) * 10 + 100);
        let entry = HostTransportEntry {
            id: endpoint_id.clone(),
            canonical_key,
            label,
            enabled: request.enabled,
            allow_p2p,
            priority,
            standby_policy: config::wire_standby_to_model(request.standby_policy),
            config: model_cfg,
        };

        // Non-MorinoRelay or disabled entries commit immediately without preflight.
        if !entry.enabled || !matches!(entry.config, RelayHostConfig::MorinoRelay { .. }) {
            self.transport.transports.push(entry);
            self.bump_route_revision(true);
            let _ = self.reconcile_transports();
            let _ = reply.send(Ok(WireTransportUpsertResult {
                schema: WIRE_SCHEMA_VERSION,
                endpoint_id,
                reused: false,
                transports: self.transports_snapshot(),
            }));
            return;
        }

        let identity = match self.ensure_identity() {
            Ok(identity) => identity,
            Err(error) => {
                let _ = reply.send(Err(WireBackendError::new(
                    WireErrorCode::WriteFailed,
                    format!("could not load host TLS identity: {error}"),
                )));
                return;
            }
        };
        let host_id = match normalize_host_id(&identity.pin_hex()) {
            Ok(id) => id,
            Err(error) => {
                let _ = reply.send(Err(WireBackendError::invalid(error.to_string())));
                return;
            }
        };
        let mut preview_entries = self.effective_entries();
        preview_entries.push(entry.clone());
        preview_entries.sort_by(|a, b| (a.priority, &a.id).cmp(&(b.priority, &b.id)));
        let standby_cap = Self::standby_caps_for_entries(&preview_entries)
            .get(&entry.id)
            .copied()
            .unwrap_or(0);
        let options = RelayHostStartOptions {
            standby_cap,
            allow_p2p: entry.allow_p2p,
            listen_port: (self.listener_port != 0).then_some(self.listener_port),
        };
        let revoked = self.revoked_device_ids.clone();
        let control_tx = self.control_tx.clone();
        tokio::spawn(async move {
            let (host, incoming) = match start_relay_host_with_options(
                entry.config.clone(),
                host_id,
                revoked,
                options,
            ) {
                Ok(pair) => pair,
                Err(error) => {
                    let _ = reply.send(Err(WireBackendError::new(
                        WireErrorCode::WriteFailed,
                        format!("could not start relay client: {error}"),
                    )));
                    return;
                }
            };
            let deadline = Instant::now() + RELAY_PREFLIGHT_TIMEOUT;
            loop {
                match host.status() {
                    RelayStatus::Connected { .. } => {
                        let _ = control_tx
                            .send(Request::FinishTransportUpsert {
                                entry,
                                relay_host: host,
                                relay_incoming: incoming,
                                standby_cap,
                                reply,
                            })
                            .await;
                        return;
                    }
                    RelayStatus::Error { message }
                    | RelayStatus::Reconnecting {
                        last_error: Some(message),
                        ..
                    } => {
                        drop(incoming);
                        drop(host);
                        let _ = reply.send(Err(WireBackendError::new(
                            WireErrorCode::WriteFailed,
                            format!("relay verification failed: {message}"),
                        )));
                        return;
                    }
                    _ => {
                        if Instant::now() >= deadline {
                            drop(incoming);
                            drop(host);
                            let _ = reply.send(Err(WireBackendError::new(
                                WireErrorCode::DeadlineExceeded,
                                "timed out connecting to relay server",
                            )));
                            return;
                        }
                        tokio::time::sleep(RELAY_PREFLIGHT_POLL).await;
                    }
                }
            }
        });
    }

    fn finish_transport_upsert(
        &mut self,
        entry: HostTransportEntry,
        relay_host: Arc<dyn RelayHostControl>,
        relay_incoming: RelayIncoming,
        standby_cap: u8,
    ) -> Result<WireTransportUpsertResult, WireBackendError> {
        let identity = self.ensure_identity().map_err(|_| unavailable())?;
        let endpoint_id = entry.id.clone();
        self.transport.transports.push(entry.clone());
        self.mount_active_relay(&identity, entry, standby_cap, relay_host, relay_incoming);
        self.bump_route_revision(true);
        Ok(WireTransportUpsertResult {
            schema: WIRE_SCHEMA_VERSION,
            endpoint_id,
            reused: false,
            transports: self.transports_snapshot(),
        })
    }

    fn transport_update(
        &mut self,
        request: WireTransportUpdate,
    ) -> Result<WireHostTransportsSnapshot, WireBackendError> {
        self.ensure_transport_loaded();
        if request.endpoint_id == config::ENV_ENDPOINT_ID {
            return Err(WireBackendError::new(
                WireErrorCode::Denied,
                "environment-managed transport entry is read-only",
            ));
        }
        let Some(idx) = self
            .transport
            .transports
            .iter()
            .position(|entry| entry.id == request.endpoint_id)
        else {
            return Err(WireBackendError::new(
                WireErrorCode::NotFound,
                "transport entry not found",
            ));
        };
        let mut updated = self.transport.transports[idx].clone();
        let mut needs_restart = false;
        if let Some(label) = request.label
            && !label.trim().is_empty()
        {
            updated.label = label.trim().to_owned();
        }
        if let Some(enabled) = request.enabled
            && enabled != updated.enabled
        {
            if enabled {
                let env_entry = config::env_relay_entry();
                if config::count_enabled_relays(&self.transport.transports, env_entry.as_ref())
                    >= MAX_ACTIVE_RELAYS
                {
                    return Err(WireBackendError::new(
                        WireErrorCode::Rejected,
                        "maximum active relay limit reached (4)",
                    ));
                }
            }
            updated.enabled = enabled;
        }
        if let Some(priority) = request.priority {
            updated.priority = priority;
        }
        if let Some(allow_p2p) = request.allow_p2p
            && allow_p2p != updated.allow_p2p
        {
            updated.allow_p2p = allow_p2p;
            needs_restart = true;
        }
        if let Some(policy) = request.standby_policy {
            updated.standby_policy = config::wire_standby_to_model(policy);
            needs_restart = true;
        }
        if (request.url.is_some() || request.public_url.is_some())
            && let RelayHostConfig::MorinoRelay {
                url,
                public_url,
                secret,
            } = &mut updated.config
        {
            if let Some(next_url) = request.url {
                let clean = next_url.trim().trim_end_matches('/').to_owned();
                if !is_valid_relay_url(&clean) {
                    return Err(WireBackendError::invalid("invalid relay URL"));
                }
                *url = clean;
                needs_restart = true;
            }
            if let Some(next_pub) = request.public_url {
                let clean = next_pub.trim().trim_end_matches('/').to_owned();
                if clean.is_empty() {
                    *public_url = None;
                } else {
                    if !is_valid_relay_url(&clean) {
                        return Err(WireBackendError::invalid("invalid public relay URL"));
                    }
                    *public_url = Some(clean);
                }
                needs_restart = true;
            }
            let _ = secret;
        }
        let next_key = compute_canonical_key(&updated.config)
            .map_err(|error| WireBackendError::invalid(error.to_string()))?;
        if self
            .transport
            .transports
            .iter()
            .enumerate()
            .any(|(i, other)| i != idx && other.canonical_key == next_key)
        {
            return Err(WireBackendError::new(
                WireErrorCode::Conflict,
                "another transport entry already uses the same endpoint parameters",
            ));
        }
        updated.canonical_key = next_key;
        self.transport.transports[idx] = updated;
        if needs_restart {
            self.retire_active_relay(&request.endpoint_id, true);
        }
        self.bump_route_revision(true);
        let _ = self.reconcile_transports();
        Ok(self.transports_snapshot())
    }

    fn transport_remove(
        &mut self,
        endpoint_id: &str,
    ) -> Result<WireHostTransportsSnapshot, WireBackendError> {
        self.ensure_transport_loaded();
        if endpoint_id == config::ENV_ENDPOINT_ID {
            return Err(WireBackendError::new(
                WireErrorCode::Denied,
                "environment-managed transport entry cannot be removed",
            ));
        }
        let before = self.transport.transports.len();
        self.transport
            .transports
            .retain(|entry| entry.id != endpoint_id);
        if self.transport.transports.len() == before {
            return Err(WireBackendError::new(
                WireErrorCode::NotFound,
                "transport entry not found",
            ));
        }
        self.retire_active_relay(endpoint_id, true);
        self.bump_route_revision(true);
        self.stop_p2p_hub_if_unused();
        Ok(self.transports_snapshot())
    }

    fn status(&mut self) -> WirePairingStatus {
        let now = Instant::now();
        self.prune_expired_and_closed(now);
        let mut devices: Vec<WirePairedDevice> = self
            .devices
            .values()
            .map(|entry| WirePairedDevice {
                device_id: entry.record.device_id.clone(),
                device_name: entry.record.device_name.clone(),
                fingerprint: entry.record.fingerprint.clone(),
                paired_at_unix: entry.record.paired_at_unix,
                connected: entry.connections.load(Ordering::Relaxed) > 0,
            })
            .collect();
        devices.sort_by_key(|d| d.paired_at_unix);
        WirePairingStatus {
            schema: WIRE_SCHEMA_VERSION,
            active: self.active_session.as_ref().map(|s| s.to_wire(now)),
            pending: self.pending.as_ref().map(|p| WirePendingPair {
                request_id: p.request_id.clone(),
                device_name: p.device_name.clone(),
                verification_code: p.verification_code.clone(),
            }),
            devices,
        }
    }

    fn submit_pair(&mut self, request: PairWireRequest, reply: oneshot::Sender<PairWireResponse>) {
        let now = Instant::now();
        self.prune_expired_and_closed(now);
        let Some(session) = self.active_session.as_mut() else {
            let _ = reply.send(PairWireResponse::Rejected {
                reason: "No active pairing session on host".into(),
            });
            return;
        };
        if session.expires_at <= now {
            self.expire_session("Pairing code expired");
            let _ = reply.send(PairWireResponse::Rejected {
                reason: "Pairing code expired".into(),
            });
            return;
        }
        let token_ok = request
            .token
            .as_deref()
            .is_some_and(|t| constant_time_eq_str(t.trim(), &session.token));
        let normalized_code = request
            .code
            .as_deref()
            .map(|c| c.chars().filter(char::is_ascii_digit).collect::<String>());
        let code_ok = normalized_code
            .as_deref()
            .is_some_and(|c| constant_time_eq_str(c, &session.code));
        if !token_ok && !code_ok {
            session.failed_attempts = session.failed_attempts.saturating_add(1);
            if session.failed_attempts >= MAX_FAILED_CODE_ATTEMPTS {
                self.expire_session("Too many incorrect pairing attempts");
                let _ = reply.send(PairWireResponse::Rejected {
                    reason: "Too many incorrect attempts; start a new pairing code on the host"
                        .into(),
                });
            } else {
                let _ = reply.send(PairWireResponse::Rejected {
                    reason: "Incorrect pairing code".into(),
                });
            }
            return;
        }
        let Ok(csr_der) = STANDARD.decode(request.csr_der_b64.trim()) else {
            let _ = reply.send(PairWireResponse::Rejected {
                reason: "Invalid device certificate request".into(),
            });
            return;
        };
        if csr_der.is_empty() || csr_der.len() > MAX_PAIRING_CSR_BYTES {
            let _ = reply.send(PairWireResponse::Rejected {
                reason: "Invalid device certificate request size".into(),
            });
            return;
        }
        if self.pending.is_some() {
            let _ = reply.send(PairWireResponse::Rejected {
                reason: "Another device is already awaiting approval".into(),
            });
            return;
        }
        let device_name = sanitize_device_name(&request.device_name);
        let request_id = random_hex(8).unwrap_or_else(|_| "req-1".into());
        self.pending = Some(PendingPair {
            request_id,
            device_name,
            verification_code: session.code.clone(),
            csr_der,
            reply,
        });
    }

    fn decide(
        &mut self,
        origin: u64,
        request_id: &str,
        approve: bool,
    ) -> Result<WirePairingAck, WireBackendError> {
        self.prune_expired_and_closed(Instant::now());
        let Some((owner_origin, host_name, pin)) = self
            .active_session
            .as_ref()
            .map(|s| (s.owner_origin, s.host_name.clone(), s.pin.clone()))
        else {
            if let Some(pending) = self.pending.take() {
                let _ = pending.reply.send(PairWireResponse::Rejected {
                    reason: "Pairing session expired".into(),
                });
            }
            return Err(WireBackendError::new(
                WireErrorCode::Conflict,
                "pairing session expired",
            ));
        };
        if owner_origin != origin {
            return Err(WireBackendError::new(
                WireErrorCode::Denied,
                "active pairing session belongs to another client",
            ));
        }
        let Some(pending) = self.pending.take() else {
            return Err(WireBackendError::new(
                WireErrorCode::NotFound,
                "no pending pairing request",
            ));
        };
        if pending.request_id != request_id {
            self.pending = Some(pending);
            return Err(WireBackendError::new(
                WireErrorCode::Conflict,
                "pairing request no longer matches",
            ));
        }
        if !approve {
            let _ = pending.reply.send(PairWireResponse::Rejected {
                reason: "Declined on host".into(),
            });
            return Ok(WirePairingAck {
                schema: WIRE_SCHEMA_VERSION,
                ok: true,
            });
        }
        let identity = self.identity.clone().ok_or_else(unavailable)?;
        let device_id = format!("dev-{}", random_hex(8).map_err(|_| unavailable())?);
        let (cert_der, fingerprint) = match identity.issue_client_cert(&pending.csr_der, &device_id)
        {
            Ok(pair) => pair,
            Err(error) => {
                let _ = pending.reply.send(PairWireResponse::Rejected {
                    reason: "Host rejected device certificate request".into(),
                });
                return Err(WireBackendError::invalid(format!(
                    "invalid pairing CSR: {error}"
                )));
            }
        };
        let paired_at_unix = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_secs());
        let record = PersistedDevice {
            device_id: device_id.clone(),
            device_name: pending.device_name,
            fingerprint,
            paired_at_unix,
        };
        self.devices.insert(
            device_id.clone(),
            DeviceEntry {
                record,
                stop: watch::channel(false).0,
                connections: Arc::new(AtomicUsize::new(0)),
            },
        );
        self.device_lookup.sync(&self.devices);
        if let Err(error) = self.save_devices() {
            self.devices.remove(&device_id);
            self.device_lookup.sync(&self.devices);
            let _ = pending.reply.send(PairWireResponse::Rejected {
                reason: "Host could not save paired device".into(),
            });
            return Err(WireBackendError::new(
                WireErrorCode::WriteFailed,
                format!("could not persist paired device: {error}"),
            ));
        }
        let bundle = self.build_device_route_bundle(&device_id);
        let (endpoints, port) = bundle
            .direct
            .map(|d| (d.endpoints, d.port))
            .unwrap_or_default();
        let response = PairWireResponse::Approved {
            device_id,
            host_name,
            backend_id: self.backend_id.clone(),
            server_pin: pin,
            client_cert_der_b64: STANDARD.encode(&cert_der),
            endpoints,
            port,
            route_revision: bundle.route_revision,
            relays: bundle.relays,
            relay: None,
        };
        let _ = pending.reply.send(response);
        self.expire_session("Pairing complete");
        Ok(WirePairingAck {
            schema: WIRE_SCHEMA_VERSION,
            ok: true,
        })
    }

    fn revoke(&mut self, device_id: &str) -> Result<WirePairingRevokeResult, WireBackendError> {
        let Some(entry) = self.devices.remove(device_id) else {
            return Ok(WirePairingRevokeResult {
                schema: WIRE_SCHEMA_VERSION,
                revoked: false,
            });
        };
        entry.stop.send_replace(true);
        if !self.revoked_device_ids.iter().any(|id| id == device_id) {
            self.revoked_device_ids.push(device_id.to_owned());
        }
        // Broadcast revocation immediately to every active relay transport.
        for active in self.active_relays.values() {
            active.host.revoke_device(device_id);
        }
        self.device_lookup.sync(&self.devices);
        self.save_devices().map_err(|error| {
            WireBackendError::new(
                WireErrorCode::WriteFailed,
                format!("device revoked in memory, but failed to persist: {error}"),
            )
        })?;
        Ok(WirePairingRevokeResult {
            schema: WIRE_SCHEMA_VERSION,
            revoked: true,
        })
    }
}

fn bind_remote_listener(saved_port: u16, has_devices: bool) -> io::Result<std::net::TcpListener> {
    let bind_addr = bind_socket_addr(saved_port);
    let mut last_err = None;
    let attempts = if saved_port != 0 { 20 } else { 1 };
    for attempt in 0..attempts {
        match std::net::TcpListener::bind(bind_addr) {
            Ok(listener) => return Ok(listener),
            Err(error) if saved_port != 0 && error.kind() == io::ErrorKind::AddrInUse => {
                last_err = Some(error);
                if attempt + 1 < attempts {
                    std::thread::sleep(Duration::from_millis(100));
                }
            }
            Err(error) => {
                last_err = Some(error);
                break;
            }
        }
    }
    if has_devices && saved_port != 0 {
        return Err(last_err.unwrap_or_else(|| {
            io::Error::new(io::ErrorKind::AddrInUse, "saved pairing port unavailable")
        }));
    }
    std::net::TcpListener::bind(SocketAddr::new(bind_addr.ip(), 0))
}

fn bind_socket_addr(saved_port: u16) -> SocketAddr {
    if let Ok(raw) = std::env::var("MORINO_PAIR_BIND")
        && let Ok(addr) = raw.trim().parse::<SocketAddr>()
    {
        return addr;
    }
    let port = if saved_port != 0 {
        saved_port
    } else {
        PAIRING_DEFAULT_PORT
    };
    SocketAddr::new(IpAddr::V4(Ipv4Addr::UNSPECIFIED), port)
}

fn collect_endpoints_with(advertise_hosts: Option<&str>, mut lan_ips: Vec<String>) -> Vec<String> {
    let mut out = Vec::new();
    let push_unique = |list: &mut Vec<String>, candidate: &str| {
        if !candidate.is_empty() && !list.iter().any(|existing| existing == candidate) {
            list.push(candidate.to_owned());
        }
    };
    if let Some(raw) = advertise_hosts {
        for entry in raw.split(',') {
            let trimmed = entry.trim();
            if trimmed.is_empty()
                || trimmed
                    .chars()
                    .any(|c| c.is_whitespace() || c.is_control() || matches!(c, '/' | '?' | '#'))
            {
                continue;
            }
            push_unique(&mut out, trimmed);
        }
    }
    lan_ips.sort();
    lan_ips.dedup();
    for ip in lan_ips {
        push_unique(&mut out, ip.trim());
    }
    push_unique(&mut out, "127.0.0.1");
    out
}

fn is_virtual_bridge_interface(name: &str) -> bool {
    const PREFIXES: &[&str] = &["docker", "virbr", "br-", "veth", "podman", "cni", "flannel"];
    PREFIXES.iter().any(|prefix| name.starts_with(prefix))
}

fn collect_raw_lan_ipv4s() -> Vec<String> {
    let mut lan = Vec::new();
    // SAFETY: getifaddrs allocates a linked list released by freeifaddrs.
    unsafe {
        let mut ptr: *mut libc::ifaddrs = std::ptr::null_mut();
        if libc::getifaddrs(&mut ptr) == 0 {
            let mut cur = ptr;
            while !cur.is_null() {
                let ifa = &*cur;
                let iface_name = if !ifa.ifa_name.is_null() {
                    CStr::from_ptr(ifa.ifa_name).to_string_lossy()
                } else {
                    Cow::Borrowed("")
                };
                if !is_virtual_bridge_interface(&iface_name)
                    && !ifa.ifa_addr.is_null()
                    && (*ifa.ifa_addr).sa_family as i32 == libc::AF_INET
                    && (ifa.ifa_flags as i32 & libc::IFF_UP) != 0
                {
                    let sin = &*(ifa.ifa_addr as *const libc::sockaddr_in);
                    let ip = Ipv4Addr::from(u32::from_be(sin.sin_addr.s_addr));
                    let [a, b, ..] = ip.octets();
                    let is_fake_ip_tun = a == 198 && (b == 18 || b == 19);
                    if !ip.is_loopback()
                        && !ip.is_link_local()
                        && !ip.is_unspecified()
                        && !is_fake_ip_tun
                    {
                        lan.push(ip.to_string());
                    }
                }
                cur = ifa.ifa_next;
            }
            libc::freeifaddrs(ptr);
        }
    }
    lan.sort();
    lan.dedup();
    lan
}

fn collect_ipv4_endpoints_with(env_managed: bool, saved_advertise: &[String]) -> Vec<String> {
    let lan = collect_raw_lan_ipv4s();
    let env_advertise = if env_managed {
        std::env::var("MORINO_PAIR_ADVERTISE_HOSTS").ok()
    } else {
        None
    };
    let joined;
    let advertise = if let Some(raw) = env_advertise
        .as_deref()
        .filter(|raw| !raw.trim().is_empty())
    {
        Some(raw)
    } else if !saved_advertise.is_empty() {
        joined = saved_advertise.join(",");
        Some(joined.as_str())
    } else {
        None
    };
    collect_endpoints_with(advertise, lan)
}

fn parse_advertise_list(raw: &str) -> Vec<String> {
    let mut out = Vec::new();
    for entry in raw.split(',') {
        let trimmed = entry.trim();
        if !trimmed.is_empty() && !out.iter().any(|existing: &String| existing == trimmed) {
            out.push(trimmed.to_owned());
        }
    }
    out
}

fn validate_advertise_hosts(hosts: &[String]) -> Result<Vec<String>, &'static str> {
    let mut out = Vec::new();
    for entry in hosts {
        let trimmed = entry.trim();
        if trimmed.is_empty() {
            continue;
        }
        if trimmed.len() > 253
            || trimmed
                .chars()
                .any(|c| c.is_whitespace() || c.is_control() || "/@?#\\".contains(c))
        {
            return Err("invalid advertise host entry");
        }
        if !out.iter().any(|existing: &String| existing == trimmed) {
            out.push(trimmed.to_owned());
        }
    }
    Ok(out)
}

pub(super) fn is_valid_relay_url(raw: &str) -> bool {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > 512 || trimmed.chars().any(char::is_control) {
        return false;
    }
    let Some((scheme, rest)) = trimmed.split_once("://") else {
        return false;
    };
    let lower = scheme.to_ascii_lowercase();
    if matches!(lower.as_str(), "https" | "wss") {
        return !rest.is_empty();
    }
    if matches!(lower.as_str(), "http" | "ws") {
        let authority = rest.split('/').next().unwrap_or_default();
        let host = if let Some(inner) = authority.strip_prefix('[') {
            inner.split_once(']').map(|(h, _)| h).unwrap_or_default()
        } else {
            authority.split(':').next().unwrap_or_default()
        };
        return host.eq_ignore_ascii_case("localhost") || host == "127.0.0.1" || host == "::1";
    }
    false
}

fn relay_status_to_wire(status: RelayStatus) -> WireRelayStatus {
    match status {
        RelayStatus::Disabled => WireRelayStatus::Disabled,
        RelayStatus::Connecting => WireRelayStatus::Connecting,
        RelayStatus::NeedsAuth { auth_url } => WireRelayStatus::NeedsAuth { auth_url },
        RelayStatus::Connected { endpoint_summary } => {
            WireRelayStatus::Connected { endpoint_summary }
        }
        RelayStatus::Reconnecting {
            attempt,
            last_error,
        } => WireRelayStatus::Reconnecting {
            attempt,
            last_error,
        },
        RelayStatus::Error { message } => WireRelayStatus::Error { message },
    }
}

fn sanitize_device_name(raw: &str) -> String {
    let cleaned: String = raw
        .trim()
        .chars()
        .filter(|c| !c.is_control())
        .take(64)
        .collect();
    if cleaned.is_empty() {
        "Morino Device".to_owned()
    } else {
        cleaned
    }
}

fn random_hex(len_bytes: usize) -> io::Result<String> {
    let mut buf = vec![0u8; len_bytes];
    getrandom::fill(&mut buf).map_err(|e| io::Error::other(e.to_string()))?;
    Ok(hex_encode(&buf))
}

fn random_six_digits() -> io::Result<String> {
    let mut buf = [0u8; 4];
    getrandom::fill(&mut buf).map_err(|e| io::Error::other(e.to_string()))?;
    let n = u32::from_be_bytes(buf) % 1_000_000;
    Ok(format!("{n:06}"))
}

fn constant_time_eq_str(a: &str, b: &str) -> bool {
    let ab = a.as_bytes();
    let bb = b.as_bytes();
    if ab.len() != bb.len() {
        return false;
    }
    let mut diff = 0u8;
    for i in 0..ab.len() {
        diff |= ab[i] ^ bb[i];
    }
    diff == 0
}

fn relay_endpoint_to_wire(endpoint: RelayEndpoint) -> WirePairingRelay {
    match endpoint {
        RelayEndpoint::MorinoRelay {
            url,
            host_id,
            pair_token,
        } => WirePairingRelay::MorinoRelay {
            url,
            host_id,
            pair_token,
        },
        RelayEndpoint::Tailscale {
            target,
            port,
            tailnet_id,
        } => WirePairingRelay::Tailscale {
            target,
            port,
            tailnet_id,
        },
    }
}

fn relay_grant_to_wire(entry: &HostTransportEntry, grant: RelayClientGrant) -> WireRelayGrant {
    let (enrollment, target) = match grant {
        RelayClientGrant::MorinoRelay {
            url,
            host_id,
            device_id,
            device_relay_key_b64,
            allow_p2p,
        } => (
            WireRouteEnrollment::Implicit,
            WireRelayGrantTarget::MorinoRelay {
                url,
                host_id,
                device_id,
                device_relay_key_b64,
                allow_p2p,
            },
        ),
        RelayClientGrant::Tailscale {
            target,
            port,
            tailnet_id,
            enrollment_url,
        } => (
            WireRouteEnrollment::UpstreamAuth {
                network_label: "Tailscale".to_owned(),
                upstream_url: enrollment_url.clone(),
            },
            WireRelayGrantTarget::Tailscale {
                target,
                port,
                tailnet_id,
                enrollment_url,
            },
        ),
    };
    WireRelayGrant {
        endpoint_id: entry.id.clone(),
        label: entry.label.clone(),
        priority: entry.priority,
        enrollment,
        target,
    }
}

fn unavailable() -> WireBackendError {
    WireBackendError::unsupported("remote pairing is unavailable on this daemon")
}

fn control(state: &DaemonState) -> Result<&Control, WireBackendError> {
    state.remote_tls.as_ref().ok_or_else(unavailable)
}

pub(crate) fn begin(state: &DaemonState, origin: u64, request: &OperationRequest) -> Outcome {
    let Ok(req) = serde_json::from_value::<WirePairingServiceRequest>(request.arguments.clone())
    else {
        return failed(WireBackendError::invalid("invalid pairing begin request"));
    };
    match state
        .check_host_service(req.schema, &req.service)
        .and_then(|()| control(state)?.submit(|reply| Request::Begin { origin, reply }))
    {
        Ok(session) => completed(&session),
        Err(error) => failed(error),
    }
}

pub(crate) fn status(state: &DaemonState, request: &OperationRequest) -> Outcome {
    let Ok(req) = serde_json::from_value::<WirePairingServiceRequest>(request.arguments.clone())
    else {
        return failed(WireBackendError::invalid("invalid pairing status request"));
    };
    match state
        .check_host_service(req.schema, &req.service)
        .and_then(|()| control(state)?.submit(Request::Status))
    {
        Ok(status) => completed(&status),
        Err(error) => failed(error),
    }
}

pub(crate) fn decide(state: &DaemonState, origin: u64, request: &OperationRequest) -> Outcome {
    let Ok(req) = serde_json::from_value::<WirePairingDecide>(request.arguments.clone()) else {
        return failed(WireBackendError::invalid(
            "invalid pairing decision request",
        ));
    };
    match state
        .check_host_service(req.schema, &req.service)
        .and_then(|()| {
            control(state)?.submit(|reply| Request::Decide {
                origin,
                request_id: req.request_id,
                approve: req.approve,
                reply,
            })
        }) {
        Ok(ack) => completed(&ack),
        Err(error) => failed(error),
    }
}

pub(crate) fn cancel(state: &DaemonState, origin: u64, request: &OperationRequest) -> Outcome {
    let Ok(req) = serde_json::from_value::<WirePairingServiceRequest>(request.arguments.clone())
    else {
        return failed(WireBackendError::invalid("invalid pairing cancel request"));
    };
    match state
        .check_host_service(req.schema, &req.service)
        .and_then(|()| control(state)?.submit(|reply| Request::Cancel { origin, reply }))
    {
        Ok(ack) => completed(&ack),
        Err(error) => failed(error),
    }
}

pub(crate) fn revoke(state: &DaemonState, request: &OperationRequest) -> Outcome {
    let Ok(req) = serde_json::from_value::<WirePairingRevoke>(request.arguments.clone()) else {
        return failed(WireBackendError::invalid("invalid pairing revoke request"));
    };
    let device_id = req.device_id.clone();
    match state
        .check_host_service(req.schema, &req.service)
        .and_then(|()| {
            control(state)?.submit(|reply| Request::Revoke {
                device_id: req.device_id,
                reply,
            })
        }) {
        Ok(result) => {
            if result.revoked {
                let _ = state.notifications.unregister_push(&device_id);
            }
            completed(&result)
        }
        Err(error) => failed(error),
    }
}

pub(crate) fn transports_get(state: &DaemonState, request: &OperationRequest) -> Outcome {
    let Ok(req) = serde_json::from_value::<WirePairingServiceRequest>(request.arguments.clone())
    else {
        return failed(WireBackendError::invalid("invalid transports get request"));
    };
    match state
        .check_host_service(req.schema, &req.service)
        .and_then(|()| control(state)?.submit(|reply| Request::TransportsGet { reply }))
    {
        Ok(snapshot) => completed(&snapshot),
        Err(error) => failed(error),
    }
}

pub(crate) fn transport_direct_set(state: &DaemonState, request: &OperationRequest) -> Outcome {
    let Ok(req) = serde_json::from_value::<WireTransportDirectSet>(request.arguments.clone())
    else {
        return failed(WireBackendError::invalid(
            "invalid transport direct set request",
        ));
    };
    match state
        .check_host_service(req.schema, &req.service)
        .and_then(|()| {
            control(state)?.submit(|reply| Request::TransportDirectSet {
                request: req,
                reply,
            })
        }) {
        Ok(snapshot) => completed(&snapshot),
        Err(error) => failed(error),
    }
}

pub(crate) fn transport_upsert(state: &DaemonState, request: &OperationRequest) -> Outcome {
    let Ok(req) = serde_json::from_value::<WireTransportUpsert>(request.arguments.clone()) else {
        return failed(WireBackendError::invalid(
            "invalid transport upsert request",
        ));
    };
    match state
        .check_host_service(req.schema, &req.service)
        .and_then(|()| {
            control(state)?.submit(|reply| Request::TransportUpsert {
                request: req,
                reply,
            })
        }) {
        Ok(result) => completed(&result),
        Err(error) => failed(error),
    }
}

pub(crate) fn transport_update(state: &DaemonState, request: &OperationRequest) -> Outcome {
    let Ok(req) = serde_json::from_value::<WireTransportUpdate>(request.arguments.clone()) else {
        return failed(WireBackendError::invalid(
            "invalid transport update request",
        ));
    };
    match state
        .check_host_service(req.schema, &req.service)
        .and_then(|()| {
            control(state)?.submit(|reply| Request::TransportUpdate {
                request: req,
                reply,
            })
        }) {
        Ok(snapshot) => completed(&snapshot),
        Err(error) => failed(error),
    }
}

pub(crate) fn transport_remove(state: &DaemonState, request: &OperationRequest) -> Outcome {
    let Ok(req) = serde_json::from_value::<WireTransportRemove>(request.arguments.clone()) else {
        return failed(WireBackendError::invalid(
            "invalid transport remove request",
        ));
    };
    match state
        .check_host_service(req.schema, &req.service)
        .and_then(|()| {
            control(state)?.submit(|reply| Request::TransportRemove {
                endpoint_id: req.endpoint_id,
                reply,
            })
        }) {
        Ok(snapshot) => completed(&snapshot),
        Err(error) => failed(error),
    }
}

pub(crate) fn device_routes_get(
    state: &DaemonState,
    origin: u64,
    request: &OperationRequest,
) -> Outcome {
    let Ok(req) = serde_json::from_value::<WireDeviceRoutesGet>(request.arguments.clone()) else {
        return failed(WireBackendError::invalid(
            "invalid device routes get request",
        ));
    };
    let Some(device_id) = state.paired_device_id(origin) else {
        return failed(WireBackendError::new(
            WireErrorCode::Rejected,
            "device routes require a paired device connection",
        ));
    };
    match state
        .check_host_service(req.schema, &req.service)
        .and_then(|()| control(state)?.device_routes(device_id))
    {
        Ok(bundle) => completed(&bundle),
        Err(error) => failed(error),
    }
}
