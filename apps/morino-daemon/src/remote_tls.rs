#![allow(clippy::type_complexity)]
//! Remote TLS 1.3 device pairing, UDP discovery responder, and mTLS device registry.
//!
//! Pairing management operations (`host.pairing_*`) are restricted to
//! authenticated local Unix connections and already-paired mTLS devices (`can_manage_pairing`).
//! Paired devices authenticate exclusively via mTLS client certificates signed by this daemon's
//! persistent client CA, and revoking a device immediately closes all of its active connections.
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
use morino_quic::PairedQuicListener;
use morino_relay::{
    RelayClientGrant, RelayEndpoint, RelayHostConfig, RelayHostControl, RelayIncoming,
    normalize_host_id, start_relay_host,
};
use morino_transport::remote_tls::{
    AcceptedRemote, BoxedAsyncStream, RemoteAcceptor, RemoteServerIdentity, hex_encode, server,
};
use morino_wire::{
    WIRE_SCHEMA_VERSION,
    error::{WireBackendError, WireErrorCode},
    pairing::{
        PAIRING_DEFAULT_PORT, PAIRING_DISCOVERY_PORT, PAIRING_DISCOVERY_PROBE,
        PAIRING_MAX_EXCHANGE_BYTES, PairWireRequest, PairWireResponse, PairingDiscoveryBeacon,
        PairingPayload, WirePairedDevice, WirePairingAck, WirePairingDecide, WirePairingRelay,
        WirePairingRevoke, WirePairingRevokeResult, WirePairingServiceRequest, WirePairingSession,
        WirePairingStatus, WirePendingPair, WireRelayGrant,
    },
};
use serde::{Deserialize, Serialize};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, UdpSocket},
    sync::{mpsc, mpsc::error::TrySendError, oneshot, watch},
    time::Instant,
};

use crate::{
    backend::state::DaemonState,
    ipc::outcome::{completed, failed},
};

const PAIRING_TTL: Duration = Duration::from_secs(180);
const MAX_FAILED_CODE_ATTEMPTS: u8 = 3;
const MAX_PAIRING_CSR_BYTES: usize = 2048;
const PAIR_IO_TIMEOUT: Duration = Duration::from_secs(10);
const DEVICES_FILE: &str = "devices.json";

/// Host-side control handle held on `DaemonState`.
#[derive(Clone)]
pub(crate) struct Control(mpsc::Sender<Request>);

impl Control {
    fn submit<T>(
        &self,
        make: impl FnOnce(oneshot::Sender<Result<T, WireBackendError>>) -> Request,
    ) -> Result<T, WireBackendError> {
        let (reply, receipt) = oneshot::channel();
        self.0.try_send(make(reply)).map_err(|error| match error {
            TrySendError::Full(_) => {
                WireBackendError::new(WireErrorCode::Busy, "pairing service is busy")
            }
            TrySendError::Closed(_) => unavailable(),
        })?;
        receipt.blocking_recv().map_err(|_| unavailable())?
    }

    pub(crate) fn release_origin(&self, origin: u64) {
        let _ = self.0.try_send(Request::ReleaseOrigin(origin));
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
    ReleaseOrigin(u64),
    SubmitPair {
        request: PairWireRequest,
        reply: oneshot::Sender<PairWireResponse>,
    },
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
    expires_at: Instant,
    failed_attempts: u8,
    discovery_stop: Option<watch::Sender<bool>>,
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

/// Incoming stream accepted on the remote TLS listener, WAN relay, or LAN QUIC listener.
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
        device_stop: watch::Receiver<bool>,
        guard: ConnGuard,
    },
}

/// Shared lookup for admitting verified mTLS business peers without blocking the service loop.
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

    pub(crate) fn admit(&self, fingerprint: &str) -> Option<(watch::Receiver<bool>, ConnGuard)> {
        let map = self.0.lock().unwrap_or_else(|p| p.into_inner());
        let (_, stop, connections) = map.get(fingerprint)?;
        if *stop.borrow() {
            return None;
        }
        connections.fetch_add(1, Ordering::Relaxed);
        Some((stop.subscribe(), ConnGuard(connections.clone())))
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
    ) -> Option<(BoxedAsyncStream, watch::Receiver<bool>, ConnGuard)> {
        match self.0 {
            IncomingPeerKind::QuicStream {
                stream,
                device_stop,
                guard,
            } => Some((stream, device_stop, guard)),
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
                        let (device_stop, guard) = device_registry.admit(&client_fingerprint)?;
                        Some((Box::new(stream), device_stop, guard))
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
        let mut body = vec![0u8; len];
        stream.read_exact(&mut body).await?;
        Ok::<Vec<u8>, io::Error>(body)
    })
    .await;
    let Ok(Ok(body)) = read_result else {
        return;
    };
    let Ok(request) = serde_json::from_slice::<PairWireRequest>(&body) else {
        let _ = write_pair_response(
            &mut stream,
            &PairWireResponse::Rejected {
                reason: "Invalid pairing request".into(),
            },
        )
        .await;
        return;
    };
    let (reply_tx, reply_rx) = oneshot::channel();
    if control
        .send(Request::SubmitPair {
            request,
            reply: reply_tx,
        })
        .await
        .is_err()
    {
        return;
    }
    let response = match reply_rx.await {
        Ok(response) => response,
        Err(_) => PairWireResponse::Rejected {
            reason: "Pairing session ended".into(),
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
    listener: Option<TcpListener>,
    quic_listener: Option<PairedQuicListener>,
    quic_streams_tx: mpsc::Sender<IncomingPeer>,
    quic_streams_rx: mpsc::Receiver<IncomingPeer>,
    listener_port: u16,
    listener_stop: watch::Sender<bool>,
    accept_after: Instant,
    restore_retry_at: Option<Instant>,
    devices: HashMap<String, DeviceEntry>,
    revoked_device_ids: Vec<String>,
    device_lookup: DeviceLookup,
    relay_config_override: Option<RelayHostConfig>,
    relay_host: Option<Arc<dyn RelayHostControl>>,
    relay_incoming: Option<RelayIncoming>,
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
        let service = Self {
            dir,
            backend_id,
            host_name_fn,
            control_tx: tx.clone(),
            requests: rx,
            identity: None,
            saved_port: 0,
            listener: None,
            quic_listener: None,
            quic_streams_tx,
            quic_streams_rx,
            listener_port: 0,
            listener_stop: watch::channel(false).0,
            accept_after: Instant::now(),
            restore_retry_at: None,
            devices: HashMap::new(),
            revoked_device_ids: Vec::new(),
            device_lookup: DeviceLookup::default(),
            relay_config_override: None,
            relay_host: None,
            relay_incoming: None,
            active_session: None,
            pending: None,
        };
        (Control(tx), service)
    }

    #[cfg(test)]
    pub(crate) fn with_relay_config(mut self, config: RelayHostConfig) -> Self {
        self.relay_config_override = Some(config);
        self
    }

    pub(crate) fn restore(&mut self) {
        if let Err(error) = self.load_devices() {
            eprintln!("could not load paired devices: {error}");
            return;
        }
        if !self.devices.is_empty() {
            if let Err(error) = self.ensure_listener() {
                eprintln!("could not restore remote TLS listener: {error}; retrying");
                self.restore_retry_at = Some(Instant::now() + Duration::from_secs(2));
            } else {
                self.restore_retry_at = None;
            }
        }
    }

    pub(crate) async fn next(&mut self) -> Option<IncomingPeer> {
        let expiry = self.active_session.as_ref().map(|s| s.expires_at);
        let retry_restore = self
            .restore_retry_at
            .filter(|_| self.listener.is_none() && !self.devices.is_empty());
        tokio::select! {
            biased;
            Some(request) = self.requests.recv() => {
                self.apply(request);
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
                if let Err(error) = self.ensure_listener() {
                    eprintln!("remote TLS listener restore retry failed: {error}");
                    self.restore_retry_at = Some(Instant::now() + Duration::from_secs(2));
                } else {
                    self.restore_retry_at = None;
                }
                None
            }
            socket = async {
                let listener = self.listener.as_ref().expect("listener active");
                if self.accept_after > Instant::now() {
                    tokio::time::sleep_until(self.accept_after).await;
                }
                listener.accept().await
            }, if self.listener.is_some() => {
                match (socket, self.identity.as_ref()) {
                    (Ok((socket, _)), Some(identity)) => {
                        morino_transport::remote_tls::configure_tcp_keepalive(&socket);
                        Some(IncomingPeer(IncomingPeerKind::Tls {
                            socket: Box::new(socket),
                            acceptor: identity.acceptor(),
                            control: self.control_tx.clone(),
                            device_registry: self.device_lookup.clone(),
                            stop: self.listener_stop.subscribe(),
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
                self.quic_listener.as_ref().expect("quic listener active").accept().await
            }, if self.quic_listener.is_some() => {
                if let Some(incoming) = quic_incoming {
                    let device_lookup = self.device_lookup.clone();
                    let streams_tx = self.quic_streams_tx.clone();
                    let mut listener_stop = self.listener_stop.subscribe();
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
                        let Some((mut device_stop, _conn_guard)) = device_lookup.admit(&fingerprint) else {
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
                                        let Some((stream_stop, guard)) = device_lookup.admit(&fingerprint) else {
                                            conn.close(4003, b"device revoked");
                                            break;
                                        };
                                        let peer = IncomingPeer(IncomingPeerKind::QuicStream {
                                            stream: Box::new(bidi),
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
                } else {
                    self.quic_listener = None;
                }
                None
            }
            Some(peer) = self.quic_streams_rx.recv() => Some(peer),
            relayed = async {
                self.relay_incoming.as_mut().expect("relay active").accept().await
            }, if self.relay_incoming.is_some() => {
                match (relayed, self.identity.as_ref()) {
                    (Some(stream), Some(identity)) => Some(IncomingPeer(IncomingPeerKind::Tls {
                        socket: stream,
                        acceptor: identity.acceptor(),
                        control: self.control_tx.clone(),
                        device_registry: self.device_lookup.clone(),
                        stop: self.listener_stop.subscribe(),
                    })),
                    (None, _) => {
                        self.relay_incoming = None;
                        None
                    }
                    _ => None,
                }
            }
            else => std::future::pending().await,
        }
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
        use std::io::Write as _;
        file.write_all(&bytes)?;
        file.sync_all()?;
        drop(file);
        fs::rename(&tmp, self.dir.join(DEVICES_FILE))?;
        Ok(())
    }

    fn ensure_listener(&mut self) -> io::Result<(Arc<RemoteServerIdentity>, u16)> {
        let identity = if let Some(existing) = &self.identity {
            existing.clone()
        } else {
            let loaded = Arc::new(RemoteServerIdentity::load_or_generate(&self.dir)?);
            self.identity = Some(loaded.clone());
            loaded
        };
        if self.listener.is_some() && self.listener_port != 0 {
            return Ok((identity, self.listener_port));
        }
        let std_listener = bind_remote_listener(self.saved_port, !self.devices.is_empty())?;
        let local_addr = std_listener.local_addr()?;
        let port = local_addr.port();
        std_listener.set_nonblocking(true)?;
        self.listener = Some(TcpListener::from_std(std_listener)?);
        self.listener_port = port;
        self.saved_port = port;
        self.restore_retry_at = None;
        self.listener_stop = watch::channel(false).0;
        self.accept_after = Instant::now();
        if self.quic_listener.is_none() {
            match PairedQuicListener::bind(
                local_addr,
                identity.server_cert_der(),
                identity.server_key_der(),
                identity.ca_cert_der(),
            ) {
                Ok(quic) => self.quic_listener = Some(quic),
                Err(error) => {
                    eprintln!("could not start LAN QUIC listener on {local_addr}: {error}");
                }
            }
        }
        if self.relay_host.is_none()
            && let Some(config) = self.load_relay_config()
            && let Ok(host_id) = normalize_host_id(&identity.pin_hex())
        {
            match start_relay_host(config, host_id, self.revoked_device_ids.clone()) {
                Ok((host, incoming)) => {
                    self.relay_host = Some(host);
                    self.relay_incoming = Some(incoming);
                }
                Err(error) => {
                    eprintln!("could not start WAN relay host: {error}");
                }
            }
        }
        Ok((identity, port))
    }

    fn load_relay_config(&self) -> Option<RelayHostConfig> {
        if let Some(config) = &self.relay_config_override {
            return Some(config.clone());
        }
        if let (Ok(url), Ok(secret)) = (
            std::env::var("MORINO_RELAY_URL"),
            std::env::var("MORINO_RELAY_SECRET"),
        ) && !url.trim().is_empty()
            && !secret.trim().is_empty()
        {
            return Some(RelayHostConfig::CloudflareWorker {
                url: url.trim().to_owned(),
                secret: secret.trim().to_owned(),
            });
        }
        let path = self.dir.join("relay.json");
        let metadata = fs::symlink_metadata(&path).ok()?;
        if !metadata.is_file() || metadata.permissions().mode() & 0o022 != 0 {
            return None;
        }
        let bytes = fs::read(&path).ok()?;
        serde_json::from_slice::<RelayHostConfig>(&bytes).ok()
    }

    fn maybe_stop_listener(&mut self) {
        if self.active_session.is_none() && self.devices.is_empty() {
            self.listener_stop.send_replace(true);
            self.listener = None;
            if let Some(quic) = self.quic_listener.take() {
                quic.close();
            }
            self.listener_port = 0;
            self.relay_host = None;
            self.relay_incoming = None;
        }
    }

    fn expire_session(&mut self, reason: &str) {
        if let Some(session) = self.active_session.take()
            && let Some(stop) = session.discovery_stop
        {
            stop.send_replace(true);
        }
        if let Some(pending) = self.pending.take() {
            let _ = pending.reply.send(PairWireResponse::Rejected {
                reason: reason.to_owned(),
            });
        }
        self.maybe_stop_listener();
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
        let (identity, port) = self.ensure_listener().map_err(|error| {
            eprintln!("could not start pairing listener: {error}");
            WireBackendError::new(
                WireErrorCode::WriteFailed,
                "could not start remote pairing listener",
            )
        })?;
        let session_id = random_hex(12).map_err(|_| unavailable())?;
        let token = random_hex(16).map_err(|_| unavailable())?;
        let code = random_six_digits().map_err(|_| unavailable())?;
        let endpoints = collect_ipv4_endpoints();
        let pin = identity.pin_hex();
        let host_name = (self.host_name_fn)();
        let relay = self.relay_host.as_ref().and_then(|host| {
            host.mint_pairing_endpoint(&session_id, PAIRING_TTL.as_secs())
                .ok()
                .map(relay_endpoint_to_wire)
        });
        let payload = PairingPayload {
            v: 1,
            name: host_name.clone(),
            endpoints: endpoints.clone(),
            port,
            pin: pin.clone(),
            token: token.clone(),
            code: code.clone(),
            relay,
        };
        let pair_uri = payload.encode_uri();
        let discovery_stop = spawn_discovery_responder(PairingDiscoveryBeacon {
            host_name: host_name.clone(),
            endpoints: endpoints.clone(),
            port,
            pin: pin.clone(),
        });
        let now = Instant::now();
        let session = ActivePairingSession {
            owner_origin: origin,
            session_id,
            token,
            code,
            pair_uri,
            port,
            endpoints,
            pin,
            host_name,
            expires_at: now + PAIRING_TTL,
            failed_attempts: 0,
            discovery_stop: Some(discovery_stop),
        };
        let wire = session.to_wire(now);
        self.active_session = Some(session);
        Ok(wire)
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
            let exhausted = session.failed_attempts >= MAX_FAILED_CODE_ATTEMPTS;
            if exhausted {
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
        let Some(session) = self.active_session.as_ref() else {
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
        if session.owner_origin != origin {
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
        let relay = self.relay_host.as_ref().and_then(|host| {
            host.mint_client_grant(&device_id)
                .ok()
                .map(relay_grant_to_wire)
        });
        let response = PairWireResponse::Approved {
            device_id,
            host_name: session.host_name.clone(),
            backend_id: self.backend_id.clone(),
            server_pin: session.pin.clone(),
            client_cert_der_b64: STANDARD.encode(&cert_der),
            endpoints: session.endpoints.clone(),
            port: session.port,
            relay,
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
        if let Some(relay_host) = &self.relay_host {
            relay_host.revoke_device(device_id);
        }
        self.device_lookup.sync(&self.devices);
        let save_result = self.save_devices();
        self.maybe_stop_listener();
        save_result.map_err(|error| {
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

fn bind_discovery_socket() -> io::Result<UdpSocket> {
    let addr = SocketAddr::new(IpAddr::V4(Ipv4Addr::UNSPECIFIED), PAIRING_DISCOVERY_PORT);
    #[cfg(unix)]
    {
        use std::os::unix::io::FromRawFd as _;
        // SAFETY: creating and configuring an owned IPv4 UDP socket before wrapping in std::net::UdpSocket.
        let std_socket = unsafe {
            let fd = libc::socket(libc::AF_INET, libc::SOCK_DGRAM, 0);
            if fd < 0 {
                return Err(io::Error::last_os_error());
            }
            let yes: libc::c_int = 1;
            let _ = libc::setsockopt(
                fd,
                libc::SOL_SOCKET,
                libc::SO_REUSEADDR,
                (&yes as *const libc::c_int).cast(),
                std::mem::size_of::<libc::c_int>() as libc::socklen_t,
            );
            let sin = libc::sockaddr_in {
                sin_family: libc::AF_INET as libc::sa_family_t,
                sin_port: PAIRING_DISCOVERY_PORT.to_be(),
                sin_addr: libc::in_addr {
                    s_addr: u32::from(Ipv4Addr::UNSPECIFIED).to_be(),
                },
                sin_zero: [0; 8],
                #[cfg(any(
                    target_os = "macos",
                    target_os = "ios",
                    target_os = "freebsd",
                    target_os = "openbsd",
                    target_os = "netbsd",
                    target_os = "dragonfly"
                ))]
                sin_len: std::mem::size_of::<libc::sockaddr_in>() as u8,
            };
            if libc::bind(
                fd,
                (&sin as *const libc::sockaddr_in).cast(),
                std::mem::size_of::<libc::sockaddr_in>() as libc::socklen_t,
            ) < 0
            {
                let err = io::Error::last_os_error();
                libc::close(fd);
                return Err(err);
            }
            let socket = std::net::UdpSocket::from_raw_fd(fd);
            socket.set_nonblocking(true)?;
            socket
        };
        let _ = addr;
        UdpSocket::from_std(std_socket)
    }
    #[cfg(not(unix))]
    {
        UdpSocket::bind(addr)
    }
}

fn spawn_discovery_responder(beacon: PairingDiscoveryBeacon) -> watch::Sender<bool> {
    let (stop_tx, mut stop_rx) = watch::channel(false);
    let payload = serde_json::to_vec(&beacon).unwrap_or_default();
    tokio::spawn(async move {
        let socket = match bind_discovery_socket() {
            Ok(socket) => socket,
            Err(_) => return,
        };
        let mut buf = [0u8; 256];
        loop {
            tokio::select! {
                biased;
                _ = async { let _ = stop_rx.wait_for(|v| *v).await; } => break,
                result = socket.recv_from(&mut buf) => {
                    if let Ok((len, peer)) = result
                        && &buf[..len] == PAIRING_DISCOVERY_PROBE
                    {
                        let _ = socket.send_to(&payload, peer).await;
                    }
                }
            }
        }
    });
    stop_tx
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

fn collect_ipv4_endpoints() -> Vec<String> {
    let mut lan = Vec::new();
    // SAFETY: getifaddrs allocates a linked list of interface addresses released by freeifaddrs.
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
    let advertise = std::env::var("MORINO_PAIR_ADVERTISE_HOSTS").ok();
    collect_endpoints_with(advertise.as_deref(), lan)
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
        RelayEndpoint::CloudflareWorker {
            url,
            host_id,
            pair_token,
        } => WirePairingRelay::CloudflareWorker {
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

fn relay_grant_to_wire(grant: RelayClientGrant) -> WireRelayGrant {
    match grant {
        RelayClientGrant::CloudflareWorker {
            url,
            host_id,
            device_id,
            device_relay_key_b64,
        } => WireRelayGrant::CloudflareWorker {
            url,
            host_id,
            device_id,
            device_relay_key_b64,
        },
        RelayClientGrant::Tailscale {
            target,
            port,
            tailnet_id,
        } => WireRelayGrant::Tailscale {
            target,
            port,
            tailnet_id,
        },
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
    match state
        .check_host_service(req.schema, &req.service)
        .and_then(|()| {
            control(state)?.submit(|reply| Request::Revoke {
                device_id: req.device_id,
                reply,
            })
        }) {
        Ok(result) => completed(&result),
        Err(error) => failed(error),
    }
}

#[cfg(test)]
mod tests {
    use std::net::TcpListener;

    use morino_transport::remote_tls::{
        ClientKeyPair, PairedClient, connect_pairing, parse_pin_hex,
    };

    use super::*;

    #[tokio::test]
    async fn begin_pair_approve_connect_and_revoke_lifecycle() {
        let dir = tempfile::tempdir().unwrap();
        let (control, mut service) = Service::new(
            dir.path().to_path_buf(),
            "backend-1".into(),
            Arc::new(|| "Test Mac".into()),
        );
        let service_task = tokio::spawn(async move {
            loop {
                if let Some(peer) = service.next().await {
                    tokio::spawn(async move {
                        if let Some((_stream, mut stop, _guard)) = peer.handshake().await {
                            let _ = stop.wait_for(|v| *v).await;
                        }
                    });
                }
            }
        });
        // Start pairing via control channel.
        let (tx, rx) = oneshot::channel();
        control
            .0
            .send(Request::Begin {
                origin: 1,
                reply: tx,
            })
            .await
            .unwrap();
        let session = rx.await.unwrap().unwrap();
        let pin = parse_pin_hex(&session.pin).unwrap();

        // Client submits 3 wrong codes -> session locks out.
        for _ in 0..3 {
            let (_, csr) = ClientKeyPair::generate().unwrap();
            let (tx, rx) = oneshot::channel();
            control
                .0
                .send(Request::SubmitPair {
                    request: PairWireRequest {
                        token: None,
                        code: Some("000000".into()),
                        device_name: "Bad".into(),
                        csr_der_b64: STANDARD.encode(&csr),
                    },
                    reply: tx,
                })
                .await
                .unwrap();
            let resp = rx.await.unwrap();
            assert!(matches!(resp, PairWireResponse::Rejected { .. }));
        }
        let (tx, rx) = oneshot::channel();
        control.0.send(Request::Status(tx)).await.unwrap();
        assert!(rx.await.unwrap().unwrap().active.is_none());

        // Start a fresh session and complete valid pairing with code over real TLS.
        let (tx, rx) = oneshot::channel();
        control
            .0
            .send(Request::Begin {
                origin: 1,
                reply: tx,
            })
            .await
            .unwrap();
        let session = rx.await.unwrap().unwrap();
        let (client_key, csr) = ClientKeyPair::generate().unwrap();
        let pair_req = PairWireRequest {
            token: None,
            code: Some(session.code.clone()),
            device_name: "iPhone 18 Pro".into(),
            csr_der_b64: STANDARD.encode(&csr),
        };
        let mut tls_pair = connect_pairing(&["127.0.0.1".into()], session.port, pin)
            .await
            .unwrap();
        let body = serde_json::to_vec(&pair_req).unwrap();
        tls_pair
            .write_all(&(body.len() as u32).to_be_bytes())
            .await
            .unwrap();
        tls_pair.write_all(&body).await.unwrap();
        tls_pair.flush().await.unwrap();

        // Poll until pending appears on host.
        let mut attempts = 0usize;
        let pending = loop {
            attempts += 1;
            assert!(attempts < 200, "timed out waiting for pending pair request");
            let (tx, rx) = oneshot::channel();
            control.0.send(Request::Status(tx)).await.unwrap();
            if let Some(p) = rx.await.unwrap().unwrap().pending {
                break p;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        };
        assert_eq!(pending.device_name, "iPhone 18 Pro");
        assert_eq!(pending.verification_code, session.code);

        // Approve on host.
        let (tx, rx) = oneshot::channel();
        control
            .0
            .send(Request::Decide {
                origin: 1,
                request_id: pending.request_id,
                approve: true,
                reply: tx,
            })
            .await
            .unwrap();
        assert!(rx.await.unwrap().unwrap().ok);

        // Read approved response on client TLS stream.
        let mut len_buf = [0u8; 4];
        tls_pair.read_exact(&mut len_buf).await.unwrap();
        let mut resp_buf = vec![0u8; u32::from_be_bytes(len_buf) as usize];
        tls_pair.read_exact(&mut resp_buf).await.unwrap();
        let PairWireResponse::Approved {
            device_id,
            client_cert_der_b64,
            ..
        } = serde_json::from_slice(&resp_buf).unwrap()
        else {
            panic!("expected Approved");
        };
        let client_cert = STANDARD.decode(client_cert_der_b64).unwrap();

        // Connect over business mTLS.
        let paired_client = PairedClient::new(
            vec!["127.0.0.1".into()],
            session.port,
            pin,
            client_cert,
            client_key.key_der(),
        )
        .unwrap();
        let _lane = paired_client.connect(Duration::from_secs(2)).await.unwrap();
        tokio::time::sleep(Duration::from_millis(50)).await;

        let (tx, rx) = oneshot::channel();
        control.0.send(Request::Status(tx)).await.unwrap();
        let status = rx.await.unwrap().unwrap();
        assert_eq!(status.devices.len(), 1);
        assert!(status.devices[0].connected);

        // Revoke device -> list empties and reconnect is refused.
        let (tx, rx) = oneshot::channel();
        control
            .0
            .send(Request::Revoke {
                device_id: device_id.clone(),
                reply: tx,
            })
            .await
            .unwrap();
        assert!(rx.await.unwrap().unwrap().revoked);
        assert!(paired_client.connect(Duration::from_secs(1)).await.is_err());

        service_task.abort();
    }

    #[test]
    fn collect_endpoints_prefers_advertised_then_lan_then_loopback() {
        let endpoints = collect_endpoints_with(
            Some("  host.example.com , bad/host, 203.0.113.10, host.example.com, bad host, , q?x "),
            vec![
                "192.168.1.20".into(),
                "10.0.0.5".into(),
                "192.168.1.20".into(),
            ],
        );
        assert_eq!(
            endpoints,
            vec![
                "host.example.com",
                "203.0.113.10",
                "10.0.0.5",
                "192.168.1.20",
                "127.0.0.1",
            ]
        );
        let loopback_last = collect_endpoints_with(None, vec!["172.16.0.9".into()]);
        assert_eq!(loopback_last, vec!["172.16.0.9", "127.0.0.1"]);
        assert_eq!(collect_endpoints_with(None, Vec::new()), vec!["127.0.0.1"]);
    }

    #[test]
    fn virtual_bridge_interfaces_are_filtered_while_lan_and_vpn_stay() {
        for iface in [
            "docker0",
            "virbr0",
            "br-abc123",
            "veth0123",
            "podman0",
            "cni0",
            "flannel.1",
        ] {
            assert!(is_virtual_bridge_interface(iface), "expected skip: {iface}");
        }
        for iface in [
            "en0",
            "eth0",
            "wlan0",
            "wlp3s0",
            "utun4",
            "tailscale0",
            "wg0",
        ] {
            assert!(
                !is_virtual_bridge_interface(iface),
                "expected keep: {iface}"
            );
        }
    }

    #[test]
    fn bind_remote_listener_preserves_saved_port_when_paired_devices_exist() {
        let occupant = TcpListener::bind((Ipv4Addr::UNSPECIFIED, 0)).unwrap();
        let occupied_port = occupant.local_addr().unwrap().port();
        let err = bind_remote_listener(occupied_port, true).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::AddrInUse);

        let fallback = bind_remote_listener(occupied_port, false).unwrap();
        assert_ne!(fallback.local_addr().unwrap().port(), occupied_port);
    }

    #[tokio::test]
    async fn link_token_pairing_approves_and_declines_cleanly() {
        let dir = tempfile::tempdir().unwrap();
        let (control, mut service) = Service::new(
            dir.path().to_path_buf(),
            "backend-link".into(),
            Arc::new(|| "Remote Mac".into()),
        );
        let service_task = tokio::spawn(async move {
            loop {
                if let Some(peer) = service.next().await {
                    tokio::spawn(async move {
                        if let Some((_stream, mut stop, _guard)) = peer.handshake().await {
                            let _ = stop.wait_for(|v| *v).await;
                        }
                    });
                }
            }
        });

        // Begin a session and decode the generated `morino-pair://v1?...` link.
        let (tx, rx) = oneshot::channel();
        control
            .0
            .send(Request::Begin {
                origin: 1,
                reply: tx,
            })
            .await
            .unwrap();
        let session = rx.await.unwrap().unwrap();
        let payload = PairingPayload::decode_uri(&session.pair_uri).unwrap();
        let pin = parse_pin_hex(&payload.pin).unwrap();

        // First request via link token is explicitly declined by the host.
        let (_, bad_csr) = ClientKeyPair::generate().unwrap();
        let mut tls_decline = connect_pairing(&["127.0.0.1".into()], payload.port, pin)
            .await
            .unwrap();
        let decline_body = serde_json::to_vec(&PairWireRequest {
            token: Some(payload.token.clone()),
            code: Some(payload.code.clone()),
            device_name: "Unwanted Phone".into(),
            csr_der_b64: STANDARD.encode(&bad_csr),
        })
        .unwrap();
        tls_decline
            .write_all(&(decline_body.len() as u32).to_be_bytes())
            .await
            .unwrap();
        tls_decline.write_all(&decline_body).await.unwrap();
        tls_decline.flush().await.unwrap();

        let pending_decline = {
            let mut found = None;
            for _ in 0..200 {
                let (tx, rx) = oneshot::channel();
                control.0.send(Request::Status(tx)).await.unwrap();
                if let Some(p) = rx.await.unwrap().unwrap().pending {
                    found = Some(p);
                    break;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            found.expect("timed out waiting for pending decline request")
        };
        let (tx, rx) = oneshot::channel();
        control
            .0
            .send(Request::Decide {
                origin: 1,
                request_id: pending_decline.request_id,
                approve: false,
                reply: tx,
            })
            .await
            .unwrap();
        assert!(rx.await.unwrap().unwrap().ok);

        let mut len_buf = [0u8; 4];
        tls_decline.read_exact(&mut len_buf).await.unwrap();
        let mut resp_buf = vec![0u8; u32::from_be_bytes(len_buf) as usize];
        tls_decline.read_exact(&mut resp_buf).await.unwrap();
        assert!(matches!(
            serde_json::from_slice::<PairWireResponse>(&resp_buf).unwrap(),
            PairWireResponse::Rejected { .. }
        ));

        // Second request with a fresh link session is approved and connects via mTLS.
        let (tx, rx) = oneshot::channel();
        control
            .0
            .send(Request::Begin {
                origin: 1,
                reply: tx,
            })
            .await
            .unwrap();
        let session = rx.await.unwrap().unwrap();
        let payload = PairingPayload::decode_uri(&session.pair_uri).unwrap();
        let (client_key, csr) = ClientKeyPair::generate().unwrap();
        let mut tls_pair = connect_pairing(&["127.0.0.1".into()], payload.port, pin)
            .await
            .unwrap();
        let body = serde_json::to_vec(&PairWireRequest {
            token: Some(payload.token),
            code: Some(payload.code),
            device_name: "Remote iPhone".into(),
            csr_der_b64: STANDARD.encode(&csr),
        })
        .unwrap();
        tls_pair
            .write_all(&(body.len() as u32).to_be_bytes())
            .await
            .unwrap();
        tls_pair.write_all(&body).await.unwrap();
        tls_pair.flush().await.unwrap();

        let pending = {
            let mut found = None;
            for _ in 0..200 {
                let (tx, rx) = oneshot::channel();
                control.0.send(Request::Status(tx)).await.unwrap();
                if let Some(p) = rx.await.unwrap().unwrap().pending {
                    found = Some(p);
                    break;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            found.expect("timed out waiting for pending link request")
        };
        assert_eq!(pending.device_name, "Remote iPhone");

        let (tx, rx) = oneshot::channel();
        control
            .0
            .send(Request::Decide {
                origin: 1,
                request_id: pending.request_id,
                approve: true,
                reply: tx,
            })
            .await
            .unwrap();
        assert!(rx.await.unwrap().unwrap().ok);

        let mut len_buf = [0u8; 4];
        tls_pair.read_exact(&mut len_buf).await.unwrap();
        let mut resp_buf = vec![0u8; u32::from_be_bytes(len_buf) as usize];
        tls_pair.read_exact(&mut resp_buf).await.unwrap();
        let PairWireResponse::Approved {
            client_cert_der_b64,
            ..
        } = serde_json::from_slice(&resp_buf).unwrap()
        else {
            panic!("expected Approved");
        };
        let client_cert = STANDARD.decode(client_cert_der_b64).unwrap();
        let paired_client = PairedClient::new(
            vec!["127.0.0.1".into()],
            payload.port,
            pin,
            client_cert,
            client_key.key_der(),
        )
        .unwrap();
        let _lane = paired_client.connect(Duration::from_secs(2)).await.unwrap();

        service_task.abort();
    }

    #[tokio::test]
    async fn pairing_enforces_owner_origin_expiry_dead_peer_cleanup_and_release() {
        let dir = tempfile::tempdir().unwrap();
        let (control, mut service) = Service::new(
            dir.path().to_path_buf(),
            "backend-owner".into(),
            Arc::new(|| "Owner Mac".into()),
        );
        // Owner 1 starts pairing; foreign origin 2 cannot hijack or cancel.
        let session = service.begin(1).unwrap();
        assert_eq!(service.begin(2).unwrap_err().code, WireErrorCode::Busy);
        assert_eq!(service.cancel(2).unwrap_err().code, WireErrorCode::Denied);
        assert_eq!(
            service.decide(2, "any", false).unwrap_err().code,
            WireErrorCode::Denied
        );

        // Closed pending peer is dropped during status().
        let (_, csr) = ClientKeyPair::generate().unwrap();
        let (dead_tx, dead_rx) = oneshot::channel();
        service.submit_pair(
            PairWireRequest {
                token: None,
                code: Some(session.code.clone()),
                device_name: "Gone".into(),
                csr_der_b64: STANDARD.encode(&csr),
            },
            dead_tx,
        );
        assert!(service.status().pending.is_some());
        drop(dead_rx);
        assert!(service.status().pending.is_none());

        // Expired session rejects decide() with Conflict even for decline.
        let (tx, _rx) = oneshot::channel();
        service.submit_pair(
            PairWireRequest {
                token: None,
                code: Some(session.code),
                device_name: "Late".into(),
                csr_der_b64: STANDARD.encode(&csr),
            },
            tx,
        );
        let request_id = service.status().pending.unwrap().request_id;
        service.active_session.as_mut().unwrap().expires_at = Instant::now();
        assert_eq!(
            service.decide(1, &request_id, false).unwrap_err().code,
            WireErrorCode::Conflict
        );
        assert!(service.status().active.is_none());

        // ReleaseOrigin clears only the matching owner's session.
        let _ = service.begin(7).unwrap();
        service.apply(Request::ReleaseOrigin(8));
        assert!(service.status().active.is_some());
        service.apply(Request::ReleaseOrigin(7));
        assert!(service.status().active.is_none());
        drop(control);
    }

    #[tokio::test]
    async fn daemon_relay_pairing_grants_key_connects_and_revokes_at_edge() {
        let mock = morino_relay::mock_server::MockCloudflareRelay::start("daemon-relay-secret")
            .await
            .unwrap();
        let dir = tempfile::tempdir().unwrap();
        let (control, service) = Service::new(
            dir.path().to_path_buf(),
            "backend-relay".into(),
            Arc::new(|| "Relay Mac".into()),
        );
        let mut service = service.with_relay_config(RelayHostConfig::CloudflareWorker {
            url: mock.url().to_owned(),
            secret: mock.secret().to_owned(),
        });
        let service_task = tokio::spawn(async move {
            loop {
                if let Some(peer) = service.next().await {
                    tokio::spawn(async move {
                        if let Some((_stream, mut stop, _guard)) = peer.handshake().await {
                            let _ = stop.wait_for(|v| *v).await;
                        }
                    });
                }
            }
        });

        let (tx, rx) = oneshot::channel();
        control
            .0
            .send(Request::Begin {
                origin: 1,
                reply: tx,
            })
            .await
            .unwrap();
        let session = rx.await.unwrap().unwrap();
        let payload = PairingPayload::decode_uri(&session.pair_uri).unwrap();
        let relay_ep = payload.relay.expect("pairing URI must include relay");
        let pin = parse_pin_hex(&payload.pin).unwrap();

        // Wait until the daemon's outbound control WS registers on the mock relay.
        tokio::time::sleep(Duration::from_millis(120)).await;

        let dial_ep = match relay_ep {
            WirePairingRelay::CloudflareWorker {
                url,
                host_id,
                pair_token,
            } => RelayEndpoint::CloudflareWorker {
                url,
                host_id,
                pair_token,
            },
            WirePairingRelay::Tailscale { .. } => panic!("unexpected tailscale relay"),
        };
        let pair_dialer = morino_relay::build_pairing_dialer(&dial_ep).unwrap();
        let pair_connector = morino_relay::to_transport_connector(pair_dialer);
        let (client_key, csr) = ClientKeyPair::generate().unwrap();
        let mut tls_pair = morino_transport::remote_tls::connect_pairing_with_relay(
            &[],
            0,
            pin,
            Some(pair_connector),
        )
        .await
        .unwrap();
        let body = serde_json::to_vec(&PairWireRequest {
            token: Some(payload.token),
            code: Some(payload.code),
            device_name: "WAN Client".into(),
            csr_der_b64: STANDARD.encode(&csr),
        })
        .unwrap();
        tls_pair
            .write_all(&(body.len() as u32).to_be_bytes())
            .await
            .unwrap();
        tls_pair.write_all(&body).await.unwrap();
        tls_pair.flush().await.unwrap();

        let pending = {
            let mut found = None;
            for _ in 0..200 {
                let (tx, rx) = oneshot::channel();
                control.0.send(Request::Status(tx)).await.unwrap();
                if let Some(p) = rx.await.unwrap().unwrap().pending {
                    found = Some(p);
                    break;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            found.expect("timed out waiting for pending WAN pair request")
        };
        let (tx, rx) = oneshot::channel();
        control
            .0
            .send(Request::Decide {
                origin: 1,
                request_id: pending.request_id,
                approve: true,
                reply: tx,
            })
            .await
            .unwrap();
        assert!(rx.await.unwrap().unwrap().ok);

        let mut len_buf = [0u8; 4];
        tls_pair.read_exact(&mut len_buf).await.unwrap();
        let mut resp_buf = vec![0u8; u32::from_be_bytes(len_buf) as usize];
        tls_pair.read_exact(&mut resp_buf).await.unwrap();
        let PairWireResponse::Approved {
            device_id,
            client_cert_der_b64,
            relay:
                Some(WireRelayGrant::CloudflareWorker {
                    url,
                    host_id,
                    device_id: grant_device_id,
                    device_relay_key_b64,
                }),
            ..
        } = serde_json::from_slice(&resp_buf).unwrap()
        else {
            panic!("expected Approved with CloudflareWorker relay grant");
        };
        assert_eq!(grant_device_id, device_id);
        let client_cert = STANDARD.decode(client_cert_der_b64).unwrap();
        let biz_dialer = morino_relay::build_relay_dialer(&RelayClientGrant::CloudflareWorker {
            url,
            host_id,
            device_id: grant_device_id,
            device_relay_key_b64,
        })
        .unwrap();
        let biz_connector = morino_relay::to_transport_connector(biz_dialer);
        let paired_client =
            PairedClient::new(Vec::new(), 0, pin, client_cert, client_key.key_der())
                .unwrap()
                .with_relay(biz_connector.clone());

        let lane = paired_client.connect(Duration::from_secs(2)).await.unwrap();
        drop(lane);

        // Revoke device on daemon -> relay edge immediately blocks further dials.
        let (tx, rx) = oneshot::channel();
        control
            .0
            .send(Request::Revoke {
                device_id,
                reply: tx,
            })
            .await
            .unwrap();
        assert!(rx.await.unwrap().unwrap().revoked);
        tokio::time::sleep(Duration::from_millis(80)).await;
        assert!(
            biz_connector
                .dial(morino_transport::remote_tls::RelayDialPurpose::Business)
                .await
                .is_err()
        );

        service_task.abort();
    }

    #[tokio::test]
    async fn daemon_lan_quic_accepts_multiplexed_streams_and_enforces_revocation() {
        let dir = tempfile::tempdir().unwrap();
        let (control, mut service) = Service::new(
            dir.path().to_path_buf(),
            "backend-quic".into(),
            Arc::new(|| "QUIC Mac".into()),
        );
        let service_task = tokio::spawn(async move {
            loop {
                if let Some(peer) = service.next().await {
                    tokio::spawn(async move {
                        if let Some((_stream, mut stop, _guard)) = peer.handshake().await {
                            let _ = stop.wait_for(|v| *v).await;
                        }
                    });
                }
            }
        });

        let (tx, rx) = oneshot::channel();
        control
            .0
            .send(Request::Begin {
                origin: 1,
                reply: tx,
            })
            .await
            .unwrap();
        let session = rx.await.unwrap().unwrap();
        let pin = parse_pin_hex(&session.pin).unwrap();

        // Pair over TCP `morino-pair/1`.
        let (client_key, csr) = ClientKeyPair::generate().unwrap();
        let mut tls_pair = connect_pairing(&["127.0.0.1".into()], session.port, pin)
            .await
            .unwrap();
        let body = serde_json::to_vec(&PairWireRequest {
            token: None,
            code: Some(session.code.clone()),
            device_name: "QUIC Phone".into(),
            csr_der_b64: STANDARD.encode(&csr),
        })
        .unwrap();
        tls_pair
            .write_all(&(body.len() as u32).to_be_bytes())
            .await
            .unwrap();
        tls_pair.write_all(&body).await.unwrap();
        tls_pair.flush().await.unwrap();

        let pending = {
            let mut found = None;
            for _ in 0..200 {
                let (tx, rx) = oneshot::channel();
                control.0.send(Request::Status(tx)).await.unwrap();
                if let Some(p) = rx.await.unwrap().unwrap().pending {
                    found = Some(p);
                    break;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            found.expect("timed out waiting for pending QUIC pair request")
        };
        let (tx, rx) = oneshot::channel();
        control
            .0
            .send(Request::Decide {
                origin: 1,
                request_id: pending.request_id,
                approve: true,
                reply: tx,
            })
            .await
            .unwrap();
        assert!(rx.await.unwrap().unwrap().ok);

        let mut len_buf = [0u8; 4];
        tls_pair.read_exact(&mut len_buf).await.unwrap();
        let mut resp_buf = vec![0u8; u32::from_be_bytes(len_buf) as usize];
        tls_pair.read_exact(&mut resp_buf).await.unwrap();
        let PairWireResponse::Approved {
            device_id,
            client_cert_der_b64,
            ..
        } = serde_json::from_slice(&resp_buf).unwrap()
        else {
            panic!("expected Approved");
        };
        let client_cert = STANDARD.decode(client_cert_der_b64).unwrap();

        // Connect business + multiplexed output stream over LAN QUIC on the same port.
        let quic = morino_quic::PairedQuicClient::new(
            vec!["127.0.0.1".into()],
            session.port,
            pin,
            client_cert,
            client_key.key_der(),
        )
        .unwrap();
        let _biz = quic.connect_business(Duration::from_secs(2)).await.unwrap();
        let _out = quic.open_output_lane(Duration::from_secs(2)).await.unwrap();
        tokio::time::sleep(Duration::from_millis(60)).await;

        let (tx, rx) = oneshot::channel();
        control.0.send(Request::Status(tx)).await.unwrap();
        let status = rx.await.unwrap().unwrap();
        assert_eq!(status.devices.len(), 1);
        assert!(status.devices[0].connected);

        // Revoking immediately closes the QUIC connection and refuses reconnect.
        let (tx, rx) = oneshot::channel();
        control
            .0
            .send(Request::Revoke {
                device_id,
                reply: tx,
            })
            .await
            .unwrap();
        assert!(rx.await.unwrap().unwrap().revoked);
        tokio::time::sleep(Duration::from_millis(60)).await;
        assert!(quic.open_output_lane(Duration::from_secs(1)).await.is_err());
        assert!(quic.connect_business(Duration::from_secs(1)).await.is_err());
        quic.close();

        service_task.abort();
    }
}
