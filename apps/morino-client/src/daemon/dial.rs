//! Daemon dialing, transport handshake (`Hello/Ready`), and bootstrap verification.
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
    path::PathBuf,
    sync::{Arc, Mutex},
    time::Duration,
};

use base64::{Engine as _, engine::general_purpose::STANDARD};
use morino_api::{BackendError, ErrorCode, ServiceId};
use morino_protocol::{ClientIdentity, OutputGrant, OutputMessage};
use morino_quic::{DemuxUdpSocket, PairedQuicClient, StunSocketHandle};
use morino_relay::p2p::{ClientP2pDialer, P2pUdpSocket, UdpPacket};
#[cfg(not(any(target_os = "ios", target_os = "android")))]
use morino_transport::TransportError;
use morino_transport::{
    FrameLane, OutputConnector, TcpOutputConnector, Transport, connect_tcp,
    remote_tls::{PairedClient, parse_pin_hex},
};
use tokio::sync::watch;

use super::{credentials::CredentialStore, target::DaemonTarget};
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

fn connect_remote(
    host: &str,
    port: u16,
    expected_backend: Option<&str>,
    identity: &ClientIdentity,
) -> Result<BusinessConnection, RemoteError> {
    let transport = connect_tcp(host, port).map_err(RemoteError::Transport)?;
    // Remote authentication is intentionally an empty stub for now.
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

const QUIC_HEAD_START: Duration = Duration::from_millis(150);
const P2P_HEAD_START: Duration = Duration::from_millis(2500);
const P2P_ICE_TIMEOUT: Duration = Duration::from_secs(6);
const LANE_WRITE_TIMEOUT: Duration = Duration::from_secs(4);

struct StunHandleAdapter(StunSocketHandle);

impl P2pUdpSocket for StunHandleAdapter {
    fn local_addr(&self) -> std::net::SocketAddr {
        self.0.local_addr()
    }

    fn send_to<'a>(
        &'a self,
        data: &'a [u8],
        to: std::net::SocketAddr,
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

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum ActiveCarrier {
    Unknown,
    Quic,
    TcpOrRelay,
}

struct PairedRemoteLane {
    quic: Option<PairedQuicClient>,
    p2p_dialer: Option<Arc<ClientP2pDialer>>,
    p2p_stop: Mutex<Option<watch::Sender<bool>>>,
    tls: PairedClient,
    carrier: Mutex<ActiveCarrier>,
    has_direct_endpoints: bool,
}

impl PairedRemoteLane {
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

    fn dial_business(&self) -> Result<FrameLane, morino_transport::TransportError> {
        let dial_started = std::time::Instant::now();
        let quic = self.quic.clone();
        let p2p_dialer = self.p2p_dialer.clone();
        let has_direct = self.has_direct_endpoints;
        let tls = self.tls.clone();
        let (winner, lane, next_p2p_stop, carrier_label, fallback_label) =
            Self::run_blocking(async move {
                if !has_direct {
                    let Some(quic) = quic else {
                        let lane = tls.connect(LANE_WRITE_TIMEOUT).await?;
                        return Ok((ActiveCarrier::TcpOrRelay, lane, None, "relay", "disabled"));
                    };
                    let Some(p2p) = p2p_dialer else {
                        let lane = tls.connect(LANE_WRITE_TIMEOUT).await?;
                        return Ok((ActiveCarrier::TcpOrRelay, lane, None, "relay", "disabled"));
                    };
                    // Relay mode Happy Eyeballs: give `is` ICE + P2P QUIC a head-start.
                    // Fast-fail (e.g. `relay-only` 503 or unsupported 404) wakes warm Relay immediately.
                    let p2p_failed = Arc::new(tokio::sync::Notify::new());
                    let p2p_failed_wait = p2p_failed.clone();
                    let p2p_reason = Arc::new(Mutex::new("timeout"));
                    let p2p_reason_write = p2p_reason.clone();
                    let mut set = tokio::task::JoinSet::new();
                    set.spawn(async move {
                        let outcome = async {
                            let bind_addr = std::net::SocketAddr::new(
                                std::net::IpAddr::V4(std::net::Ipv4Addr::UNSPECIFIED),
                                0,
                            );
                            let (demux_socket, stun_handle) = DemuxUdpSocket::bind(bind_addr)
                                .map_err(morino_transport::TransportError::Io)?;
                            let (stop_tx, stop_rx) = watch::channel(false);
                            let nominated = p2p
                                .punch(StunHandleAdapter(stun_handle), P2P_ICE_TIMEOUT, stop_rx)
                                .await
                                .map_err(morino_transport::TransportError::Io)?;
                            let lane = match quic
                                .connect_over_socket(demux_socket, nominated, LANE_WRITE_TIMEOUT)
                                .await
                            {
                                Ok(lane) => lane,
                                Err(err) => {
                                    stop_tx.send_replace(true);
                                    return Err(err);
                                }
                            };
                            Ok((ActiveCarrier::Quic, lane, Some(stop_tx), "p2p_quic", "none"))
                        }
                        .await;
                        if let Err(ref err) = outcome {
                            let reason = match err {
                                morino_transport::TransportError::Timeout => "timeout",
                                morino_transport::TransportError::Io(io_err) => {
                                    match io_err.kind() {
                                        std::io::ErrorKind::Unsupported => "unsupported",
                                        std::io::ErrorKind::TimedOut => "timeout",
                                        _ => "p2p_failed",
                                    }
                                }
                                _ => "p2p_failed",
                            };
                            if let Ok(mut slot) = p2p_reason_write.lock() {
                                *slot = reason;
                            }
                            p2p_failed.notify_one();
                        }
                        outcome
                    });
                    set.spawn(async move {
                        tokio::select! {
                            () = tokio::time::sleep(P2P_HEAD_START) => {}
                            () = p2p_failed_wait.notified() => {}
                        }
                        let lane = tls.connect(LANE_WRITE_TIMEOUT).await?;
                        let fallback = p2p_reason.lock().map(|r| *r).unwrap_or("timeout");
                        Ok((ActiveCarrier::TcpOrRelay, lane, None, "relay", fallback))
                    });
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
                    return Err(last_err.unwrap_or(morino_transport::TransportError::Closed));
                }

                let Some(quic) = quic else {
                    let lane = tls.connect(LANE_WRITE_TIMEOUT).await?;
                    return Ok((
                        ActiveCarrier::TcpOrRelay,
                        lane,
                        None,
                        "direct_tls",
                        "disabled",
                    ));
                };
                // Happy Eyeballs: start QUIC at 0ms; start TCP+TLS (and optional relay)
                // after 150ms, or immediately if QUIC fails fast (e.g. UDP blocked).
                let quic_failed = Arc::new(tokio::sync::Notify::new());
                let quic_failed_wait = quic_failed.clone();
                let quic_reason = Arc::new(Mutex::new("timeout"));
                let quic_reason_write = quic_reason.clone();
                let mut set = tokio::task::JoinSet::new();
                set.spawn(async move {
                    match quic.connect_business(LANE_WRITE_TIMEOUT).await {
                        Ok(lane) => Ok((ActiveCarrier::Quic, lane, None, "direct_quic", "none")),
                        Err(err) => {
                            let reason = match err {
                                morino_transport::TransportError::Timeout => "timeout",
                                _ => "quic_failed",
                            };
                            if let Ok(mut slot) = quic_reason_write.lock() {
                                *slot = reason;
                            }
                            quic_failed.notify_one();
                            Err(err)
                        }
                    }
                });
                set.spawn(async move {
                    tokio::select! {
                        () = tokio::time::sleep(QUIC_HEAD_START) => {}
                        () = quic_failed_wait.notified() => {}
                    }
                    let lane = tls.connect(LANE_WRITE_TIMEOUT).await?;
                    let fallback = quic_reason.lock().map(|r| *r).unwrap_or("timeout");
                    Ok((
                        ActiveCarrier::TcpOrRelay,
                        lane,
                        None,
                        "direct_tls",
                        fallback,
                    ))
                });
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
            })?;
        crate::logging::remote_carrier(
            if has_direct { "direct" } else { "relay" },
            carrier_label,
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

    fn dial_output(&self) -> Result<FrameLane, morino_transport::TransportError> {
        let active = self
            .carrier
            .lock()
            .map(|s| *s)
            .unwrap_or(ActiveCarrier::Unknown);
        let quic = self.quic.clone().filter(|_| active == ActiveCarrier::Quic);
        let tls = self.tls.clone();
        Self::run_blocking(async move {
            if let Some(quic) = quic
                && let Ok(lane) = quic.open_output_lane(LANE_WRITE_TIMEOUT).await
            {
                return Ok(lane);
            }
            tls.connect(LANE_WRITE_TIMEOUT).await
        })
    }
}

impl Drop for PairedRemoteLane {
    fn drop(&mut self) {
        if let Ok(mut slot) = self.p2p_stop.lock()
            && let Some(stop) = slot.take()
        {
            stop.send_replace(true);
        }
        if let Some(quic) = &self.quic {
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
        let mut paired = PairedClient::new(
            self.endpoints.clone(),
            self.port,
            pin,
            client_cert.clone(),
            client_key.clone(),
        )
        .map_err(|error| RemoteError::Transport(morino_transport::TransportError::Io(error)))?;
        let mut p2p_dialer = None;
        if let Some(wire_grant) = creds.relay {
            let grant = match wire_grant {
                morino_wire::pairing::WireRelayGrant::CloudflareWorker {
                    url,
                    host_id,
                    device_id,
                    device_relay_key_b64,
                } => morino_relay::RelayClientGrant::CloudflareWorker {
                    url,
                    host_id,
                    device_id,
                    device_relay_key_b64,
                },
                morino_wire::pairing::WireRelayGrant::Tailscale {
                    target,
                    port,
                    tailnet_id,
                } => morino_relay::RelayClientGrant::Tailscale {
                    target,
                    port,
                    tailnet_id,
                },
            };
            p2p_dialer = morino_relay::build_p2p_dialer(&grant).ok();
            if let Ok(dialer) = morino_relay::build_relay_dialer(&grant) {
                paired = paired.with_relay(morino_relay::to_transport_connector(dialer));
            }
        }
        let has_direct_endpoints =
            self.port != 0 && self.endpoints.iter().any(|ep| !ep.trim().is_empty());
        let quic_disabled = std::env::var_os("MORINO_DISABLE_QUIC").is_some_and(|v| v == "1");
        let quic = if has_direct_endpoints && !quic_disabled {
            PairedQuicClient::new(
                self.endpoints.clone(),
                self.port,
                pin,
                client_cert,
                client_key,
            )
            .ok()
        } else if !has_direct_endpoints && !quic_disabled && p2p_dialer.is_some() {
            PairedQuicClient::new_p2p(pin, client_cert, client_key).ok()
        } else {
            None
        };
        let lane = Arc::new(PairedRemoteLane {
            quic,
            p2p_dialer,
            p2p_stop: Mutex::new(None),
            tls: paired,
            carrier: Mutex::new(ActiveCarrier::Unknown),
            has_direct_endpoints,
        });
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

/// Establish a typed, bootstrap-verified connection for `target`.
///
/// Does not read or project the workspace registry; callers inspect `service`
/// and read/validate the initial registry separately.
impl ClientControl {
    /// Capture local startup authority at the native composition boundary.
    ///
    /// A desktop client may start the bundled daemon when nothing answers; a
    /// mobile client only attaches to the profile's socket.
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
            ..
        } => ClientControl::connect_with_connector(Arc::new(PairedTlsConnector {
            endpoints: endpoints.clone(),
            port: *port,
            server_pin: server_pin.clone(),
            device_id: device_id.clone(),
            expected_backend: expected_backend.clone(),
            credentials_directory: credentials_directory.clone(),
            identity: ClientIdentity {
                name: client_name.to_owned(),
                version: client_version.to_owned(),
            },
        }))?,
    };
    let service = control.daemon_service_id()?;
    Ok(AdmittedConnection { control, service })
}
