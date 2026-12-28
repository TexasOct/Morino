//! Async paired LAN QUIC transport sharing the daemon's mTLS identity and UDP port.
//!
//! Uses ALPN `morino-remote-quic/1` with mandatory mutual TLS (device leaf certs
//! signed by the daemon's persistent client CA) and SPKI pinning on the client.
//! One live QUIC connection multiplexes both the business lane and every PTY
//! output lane as independent bidirectional streams.
use std::{
    io,
    net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr},
    pin::Pin,
    sync::{Arc, Mutex},
    task::{Context, Poll},
    time::Duration,
};

use morino_transport::{
    DuplexTransport, FrameLane, Transport, TransportError, loopback_tls,
    remote_tls::{cert_sha256, current_network_generation, hex_encode, spki_sha256},
};
use quinn::{Connection, Endpoint, Incoming, RecvStream, SendStream};
use rustls::{
    ClientConfig, DigitallySignedStruct, RootCertStore, ServerConfig, SignatureScheme,
    client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier},
    crypto::{CryptoProvider, verify_tls12_signature, verify_tls13_signature},
    pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer, ServerName, UnixTime},
    server::WebPkiClientVerifier,
};
use tokio::{
    io::{AsyncRead, AsyncWrite, ReadBuf},
    task::{JoinHandle, JoinSet},
};

pub const PAIRED_QUIC_ALPN: &[u8] = b"morino-remote-quic/1";
const SERVER_NAME: &str = "morino";
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(6);

/// Bidirectional QUIC stream exposed as an async byte stream for `loopback_tls::bridge`.
pub struct QuicBidiStream {
    send: SendStream,
    recv: RecvStream,
}

impl QuicBidiStream {
    fn new(send: SendStream, recv: RecvStream) -> Self {
        Self { send, recv }
    }
}

impl AsyncRead for QuicBidiStream {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        Pin::new(&mut self.recv).poll_read(cx, buf)
    }
}

impl AsyncWrite for QuicBidiStream {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        Pin::new(&mut self.send)
            .poll_write(cx, buf)
            .map_err(io::Error::from)
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.send).poll_flush(cx)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.send).poll_shutdown(cx)
    }
}

fn paired_transport_config() -> quinn::TransportConfig {
    let mut cfg = quinn::TransportConfig::default();
    cfg.max_concurrent_bidi_streams(64u32.into());
    cfg.max_concurrent_uni_streams(0u32.into());
    cfg.keep_alive_interval(Some(Duration::from_secs(15)));
    cfg.max_idle_timeout(Some(
        Duration::from_secs(45)
            .try_into()
            .expect("valid idle timeout"),
    ));
    cfg.stream_receive_window((20 * 1024 * 1024u32).into());
    cfg.receive_window((128 * 1024 * 1024u32).into());
    cfg.send_window(128 * 1024 * 1024);
    cfg
}

/// Async QUIC listener enforcing mandatory paired mTLS on UDP `addr`.
pub struct PairedQuicListener {
    endpoint: Endpoint,
}

fn build_server_config(
    server_cert_der: &[u8],
    server_key_der: &[u8],
    ca_cert_der: &[u8],
) -> io::Result<quinn::ServerConfig> {
    let mut roots = RootCertStore::empty();
    roots
        .add(CertificateDer::from(ca_cert_der.to_vec()))
        .map_err(io::Error::other)?;
    let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    let verifier = WebPkiClientVerifier::builder_with_provider(Arc::new(roots), provider.clone())
        .build()
        .map_err(io::Error::other)?;
    let mut crypto = ServerConfig::builder_with_provider(provider)
        .with_protocol_versions(&[&rustls::version::TLS13])
        .map_err(io::Error::other)?
        .with_client_cert_verifier(verifier)
        .with_single_cert(
            vec![CertificateDer::from(server_cert_der.to_vec())],
            PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(server_key_der.to_vec())),
        )
        .map_err(io::Error::other)?;
    crypto.alpn_protocols = vec![PAIRED_QUIC_ALPN.to_vec()];
    crypto.send_tls13_tickets = 0;

    let quic_crypto =
        quinn::crypto::rustls::QuicServerConfig::try_from(crypto).map_err(io::Error::other)?;
    let mut server_config = quinn::ServerConfig::with_crypto(Arc::new(quic_crypto));
    server_config.migration(false);
    server_config.transport_config(Arc::new(paired_transport_config()));
    Ok(server_config)
}

fn build_client_config(
    expected_pin: [u8; 32],
    client_cert_der: Vec<u8>,
    client_key_der: Vec<u8>,
) -> io::Result<quinn::ClientConfig> {
    let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    let verifier = Arc::new(PairedPinVerifier {
        expected_pin,
        provider: provider.clone(),
    });
    let mut crypto = ClientConfig::builder_with_provider(provider)
        .with_protocol_versions(&[&rustls::version::TLS13])
        .map_err(io::Error::other)?
        .dangerous()
        .with_custom_certificate_verifier(verifier)
        .with_client_auth_cert(
            vec![CertificateDer::from(client_cert_der)],
            PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(client_key_der)),
        )
        .map_err(io::Error::other)?;
    crypto.alpn_protocols = vec![PAIRED_QUIC_ALPN.to_vec()];
    crypto.resumption = rustls::client::Resumption::disabled();

    let quic_crypto =
        quinn::crypto::rustls::QuicClientConfig::try_from(crypto).map_err(io::Error::other)?;
    let mut client_config = quinn::ClientConfig::new(Arc::new(quic_crypto));
    client_config.transport_config(Arc::new(paired_transport_config()));
    Ok(client_config)
}

impl PairedQuicListener {
    pub fn bind(
        addr: SocketAddr,
        server_cert_der: &[u8],
        server_key_der: &[u8],
        ca_cert_der: &[u8],
    ) -> io::Result<Self> {
        let server_config = build_server_config(server_cert_der, server_key_der, ca_cert_der)?;
        let endpoint = Endpoint::server(server_config, addr)?;
        Ok(Self { endpoint })
    }

    pub fn bind_abstract_socket(
        socket: Arc<dyn quinn::AsyncUdpSocket>,
        server_cert_der: &[u8],
        server_key_der: &[u8],
        ca_cert_der: &[u8],
    ) -> io::Result<Self> {
        let server_config = build_server_config(server_cert_der, server_key_der, ca_cert_der)?;
        let runtime = quinn::default_runtime()
            .ok_or_else(|| io::Error::other("no async runtime available for QUIC"))?;
        let endpoint = Endpoint::new_with_abstract_socket(
            quinn::EndpointConfig::default(),
            Some(server_config),
            socket,
            runtime,
        )?;
        Ok(Self { endpoint })
    }

    pub fn local_addr(&self) -> io::Result<SocketAddr> {
        self.endpoint.local_addr()
    }

    pub async fn accept(&self) -> Option<IncomingQuicPeer> {
        let incoming = self.endpoint.accept().await?;
        Some(IncomingQuicPeer { incoming })
    }

    pub fn close(&self) {
        self.endpoint.close(0u32.into(), b"host shutdown");
    }
}

/// Pending QUIC handshake waiting to complete mTLS verification.
pub struct IncomingQuicPeer {
    incoming: Incoming,
}

impl IncomingQuicPeer {
    pub async fn handshake(self) -> io::Result<AcceptedQuicConnection> {
        let connection = tokio::time::timeout(HANDSHAKE_TIMEOUT, self.incoming)
            .await
            .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "QUIC handshake timed out"))?
            .map_err(|e| io::Error::new(io::ErrorKind::PermissionDenied, e.to_string()))?;
        let certs = connection
            .peer_identity()
            .and_then(|id| id.downcast::<Vec<CertificateDer<'static>>>().ok())
            .ok_or_else(|| {
                connection.close(4003u32.into(), b"client certificate required");
                io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    "paired QUIC connection requires a client certificate",
                )
            })?;
        let leaf = certs.first().ok_or_else(|| {
            connection.close(4003u32.into(), b"client certificate required");
            io::Error::new(
                io::ErrorKind::PermissionDenied,
                "paired QUIC connection presented an empty certificate chain",
            )
        })?;
        let client_fingerprint = hex_encode(&cert_sha256(leaf.as_ref()));
        Ok(AcceptedQuicConnection {
            connection,
            client_fingerprint,
        })
    }
}

/// Authenticated mTLS QUIC connection yielding multiplexed business and PTY streams.
#[derive(Clone)]
pub struct AcceptedQuicConnection {
    connection: Connection,
    client_fingerprint: String,
}

impl AcceptedQuicConnection {
    pub fn client_fingerprint(&self) -> &str {
        &self.client_fingerprint
    }

    pub async fn accept_bi(&self) -> io::Result<QuicBidiStream> {
        let (send, recv) = self
            .connection
            .accept_bi()
            .await
            .map_err(|e| io::Error::new(io::ErrorKind::ConnectionReset, e.to_string()))?;
        Ok(QuicBidiStream::new(send, recv))
    }

    pub fn close(&self, code: u32, reason: &[u8]) {
        self.connection.close(code.into(), reason);
    }
}

#[derive(Debug)]
struct PairedPinVerifier {
    expected_pin: [u8; 32],
    provider: Arc<CryptoProvider>,
}

fn constant_time_eq_32(a: &[u8; 32], b: &[u8; 32]) -> bool {
    let mut diff = 0u8;
    for i in 0..32 {
        diff |= a[i] ^ b[i];
    }
    diff == 0
}

impl ServerCertVerifier for PairedPinVerifier {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _server_name: &ServerName<'_>,
        _ocsp_response: &[u8],
        _now: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        let actual =
            spki_sha256(end_entity.as_ref()).map_err(|e| rustls::Error::General(e.to_string()))?;
        if !constant_time_eq_32(&actual, &self.expected_pin) {
            return Err(rustls::Error::General(
                "server identity pin mismatch".into(),
            ));
        }
        Ok(ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        verify_tls12_signature(
            message,
            cert,
            dss,
            &self.provider.signature_verification_algorithms,
        )
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        verify_tls13_signature(
            message,
            cert,
            dss,
            &self.provider.signature_verification_algorithms,
        )
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.provider
            .signature_verification_algorithms
            .supported_schemes()
    }
}

struct ActiveQuicConn {
    endpoint: Endpoint,
    connection: Connection,
    network_gen: u64,
}

/// Reusable paired mTLS QUIC client supporting endpoint racing and stream multiplexing.
#[derive(Clone)]
pub struct PairedQuicClient {
    endpoints: Vec<String>,
    port: u16,
    client_config: quinn::ClientConfig,
    preferred_endpoint: Arc<Mutex<Option<(u64, String)>>>,
    active: Arc<Mutex<Option<ActiveQuicConn>>>,
}

impl PairedQuicClient {
    pub fn new(
        endpoints: Vec<String>,
        port: u16,
        expected_pin: [u8; 32],
        client_cert_der: Vec<u8>,
        client_key_der: Vec<u8>,
    ) -> io::Result<Self> {
        if port == 0 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "invalid QUIC port",
            ));
        }
        let client_config = build_client_config(expected_pin, client_cert_der, client_key_der)?;
        Ok(Self {
            endpoints,
            port,
            client_config,
            preferred_endpoint: Arc::new(Mutex::new(None)),
            active: Arc::new(Mutex::new(None)),
        })
    }

    /// Construct a P2P-only paired mTLS QUIC client that dials over a punched abstract socket.
    pub fn new_p2p(
        expected_pin: [u8; 32],
        client_cert_der: Vec<u8>,
        client_key_der: Vec<u8>,
    ) -> io::Result<Self> {
        let client_config = build_client_config(expected_pin, client_cert_der, client_key_der)?;
        Ok(Self {
            endpoints: Vec::new(),
            port: 0,
            client_config,
            preferred_endpoint: Arc::new(Mutex::new(None)),
            active: Arc::new(Mutex::new(None)),
        })
    }

    /// Connect a paired mTLS QUIC session over an already-punched UDP socket and retain it
    /// for subsequent [`Self::open_output_lane`] multiplexing calls.
    pub async fn connect_over_socket(
        &self,
        socket: Arc<dyn quinn::AsyncUdpSocket>,
        remote_addr: SocketAddr,
        write_timeout: Duration,
    ) -> Result<FrameLane, TransportError> {
        let network_gen = current_network_generation();
        let runtime = quinn::default_runtime().ok_or_else(|| {
            TransportError::Io(io::Error::other("no async runtime available for QUIC"))
        })?;
        let mut endpoint = Endpoint::new_with_abstract_socket(
            quinn::EndpointConfig::default(),
            None,
            socket,
            runtime,
        )
        .map_err(TransportError::Io)?;
        endpoint.set_default_client_config(self.client_config.clone());
        let connecting = endpoint
            .connect(remote_addr, SERVER_NAME)
            .map_err(|err| TransportError::Io(io::Error::other(err.to_string())))?;
        let connection = tokio::time::timeout(HANDSHAKE_TIMEOUT, connecting)
            .await
            .map_err(|_| TransportError::Timeout)?
            .map_err(|err| {
                TransportError::Io(io::Error::new(
                    io::ErrorKind::ConnectionRefused,
                    err.to_string(),
                ))
            })?;

        if let Ok(mut slot) = self.active.lock() {
            if let Some(prev) = slot.replace(ActiveQuicConn {
                endpoint,
                connection: connection.clone(),
                network_gen,
            }) {
                prev.endpoint.close(0u32.into(), b"replaced");
            }
        }
        open_bidi_lane(connection, write_timeout).await
    }

    pub async fn connect_business(
        &self,
        write_timeout: Duration,
    ) -> Result<(String, FrameLane), TransportError> {
        let network_gen = current_network_generation();
        let preferred = self.preferred_endpoint.lock().ok().and_then(|slot| {
            slot.as_ref()
                .filter(|(g, _)| *g == network_gen)
                .map(|(_, ep)| ep.clone())
        });
        let (winner, endpoint, connection) = race_quic_endpoints(
            &self.endpoints,
            self.port,
            preferred.as_deref(),
            &self.client_config,
        )
        .await
        .map_err(|e| {
            if e.kind() == io::ErrorKind::TimedOut {
                TransportError::Timeout
            } else {
                TransportError::Io(e)
            }
        })?;

        if let Ok(mut slot) = self.preferred_endpoint.lock() {
            *slot = Some((network_gen, winner.clone()));
        }
        if let Ok(mut slot) = self.active.lock() {
            if let Some(prev) = slot.replace(ActiveQuicConn {
                endpoint: endpoint.clone(),
                connection: connection.clone(),
                network_gen,
            }) {
                prev.endpoint.close(0u32.into(), b"replaced");
            }
        }
        let lane = open_bidi_lane(connection, write_timeout).await?;
        Ok((winner, lane))
    }

    /// Open a multiplexed bidirectional stream on the current live QUIC connection.
    pub async fn open_output_lane(
        &self,
        write_timeout: Duration,
    ) -> Result<FrameLane, TransportError> {
        let network_gen = current_network_generation();
        let connection = self
            .active
            .lock()
            .ok()
            .and_then(|slot| {
                slot.as_ref()
                    .filter(|conn| {
                        conn.network_gen == network_gen && conn.connection.close_reason().is_none()
                    })
                    .map(|conn| conn.connection.clone())
            })
            .ok_or(TransportError::Closed)?;
        open_bidi_lane(connection, write_timeout).await
    }

    pub fn close(&self) {
        if let Ok(mut slot) = self.active.lock()
            && let Some(active) = slot.take()
        {
            active.endpoint.close(0u32.into(), b"client shutdown");
        }
    }
}

async fn open_bidi_lane(
    connection: Connection,
    write_timeout: Duration,
) -> Result<FrameLane, TransportError> {
    let (send, recv) = tokio::time::timeout(HANDSHAKE_TIMEOUT, connection.open_bi())
        .await
        .map_err(|_| TransportError::Timeout)?
        .map_err(|e| TransportError::Io(io::Error::new(io::ErrorKind::ConnectionReset, e)))?;
    let stream = QuicBidiStream::new(send, recv);
    let (socket, relay) = loopback_tls::bridge(stream)?;
    let mut lane = socket.into_lane(write_timeout)?;
    lane.cancel = Box::new(QuicLaneCancel {
        native: lane.cancel,
        relay: tokio::spawn(relay),
    });
    Ok(lane)
}

struct QuicLaneCancel {
    native: Box<dyn Transport>,
    relay: JoinHandle<io::Result<()>>,
}

impl Transport for QuicLaneCancel {
    fn send(&mut self, _: &[u8]) -> Result<(), TransportError> {
        Err(TransportError::Closed)
    }

    fn receive(&mut self) -> Result<Vec<u8>, TransportError> {
        Err(TransportError::Closed)
    }

    fn shutdown(&mut self) -> Result<(), TransportError> {
        self.relay.abort();
        self.native.shutdown()
    }
}

impl Drop for QuicLaneCancel {
    fn drop(&mut self) {
        let _ = self.shutdown();
    }
}

fn is_loopback_endpoint(ep: &str) -> bool {
    ep == "127.0.0.1"
        || ep == "::1"
        || ep.eq_ignore_ascii_case("localhost")
        || ep.parse::<IpAddr>().is_ok_and(|ip| ip.is_loopback())
}

fn error_priority(error: &io::Error) -> u8 {
    match error.kind() {
        io::ErrorKind::InvalidData | io::ErrorKind::PermissionDenied => 4,
        io::ErrorKind::ConnectionRefused => 3,
        io::ErrorKind::UnexpectedEof => 1,
        io::ErrorKind::TimedOut => 0,
        _ => 2,
    }
}

async fn dial_single_quic(
    ep: &str,
    port: u16,
    timeout: Duration,
    client_config: quinn::ClientConfig,
) -> io::Result<(Endpoint, Connection)> {
    let addr = resolve_socket_addr(ep, port).await?;
    let bind_addr = match addr {
        SocketAddr::V4(_) => SocketAddr::new(IpAddr::V4(Ipv4Addr::UNSPECIFIED), 0),
        SocketAddr::V6(_) => SocketAddr::new(IpAddr::V6(Ipv6Addr::UNSPECIFIED), 0),
    };
    let mut endpoint = Endpoint::client(bind_addr)?;
    endpoint.set_default_client_config(client_config);
    let connecting = endpoint
        .connect(addr, SERVER_NAME)
        .map_err(io::Error::other)?;
    let connection = tokio::time::timeout(timeout, connecting)
        .await
        .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "QUIC handshake timed out"))?
        .map_err(|e| {
            let msg = e.to_string();
            let kind = if msg.contains("pin mismatch") || msg.contains("certificate") {
                io::ErrorKind::PermissionDenied
            } else {
                io::ErrorKind::ConnectionRefused
            };
            io::Error::new(kind, msg)
        })?;
    Ok((endpoint, connection))
}

async fn resolve_socket_addr(ep: &str, port: u16) -> io::Result<SocketAddr> {
    if let Ok(ip) = ep.parse::<IpAddr>() {
        return Ok(SocketAddr::new(ip, port));
    }
    let mut resolved = tokio::net::lookup_host((ep, port)).await?;
    resolved
        .next()
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, format!("could not resolve {ep}")))
}

async fn race_quic_endpoints(
    endpoints: &[String],
    port: u16,
    preferred: Option<&str>,
    client_config: &quinn::ClientConfig,
) -> io::Result<(String, Endpoint, Connection)> {
    let mut candidates = Vec::new();
    for ep in endpoints {
        let trimmed = ep.trim();
        if trimmed.is_empty()
            || candidates
                .iter()
                .any(|existing: &String| existing == trimmed)
        {
            continue;
        }
        candidates.push(trimmed.to_owned());
        if candidates.len() >= 12 {
            break;
        }
    }
    if candidates.is_empty() {
        return Err(io::Error::new(
            io::ErrorKind::NotConnected,
            "no host endpoints",
        ));
    }

    let has_non_loopback = candidates.iter().any(|ep| !is_loopback_endpoint(ep));
    let preferred_present = preferred
        .filter(|p| !p.trim().is_empty())
        .is_some_and(|p| candidates.iter().any(|ep| ep == p.trim()));
    let preferred_trimmed = preferred.map(str::trim);

    let mut set = JoinSet::new();
    for ep in candidates {
        let loopback = is_loopback_endpoint(&ep);
        let stagger = if preferred_present && preferred_trimmed != Some(ep.as_str()) {
            Some(Duration::from_millis(120))
        } else if has_non_loopback && loopback && preferred_trimmed != Some(ep.as_str()) {
            Some(Duration::from_millis(75))
        } else {
            None
        };
        let timeout = if loopback {
            Duration::from_secs(2)
        } else {
            Duration::from_secs(4)
        };
        let config = client_config.clone();
        set.spawn(async move {
            if let Some(delay) = stagger {
                tokio::time::sleep(delay).await;
            }
            dial_single_quic(&ep, port, timeout, config)
                .await
                .map(|(endpoint, conn)| (ep.clone(), endpoint, conn))
                .map_err(|err| (ep, err))
        });
    }

    let mut best_err: Option<(u8, String, io::Error)> = None;
    while let Some(joined) = set.join_next().await {
        match joined {
            Ok(Ok(winner)) => {
                set.abort_all();
                return Ok(winner);
            }
            Ok(Err((ep, error))) => {
                let rank = error_priority(&error);
                if best_err
                    .as_ref()
                    .is_none_or(|(best_rank, _, _)| rank > *best_rank)
                {
                    best_err = Some((rank, ep, error));
                }
            }
            Err(error) => {
                let err = io::Error::other(error);
                let rank = error_priority(&err);
                if best_err
                    .as_ref()
                    .is_none_or(|(best_rank, _, _)| rank > *best_rank)
                {
                    best_err = Some((rank, String::new(), err));
                }
            }
        }
    }
    match best_err {
        Some((_, ep, err)) if !ep.is_empty() => {
            Err(io::Error::new(err.kind(), format!("{ep}:{port}: {err}")))
        }
        Some((_, _, err)) => Err(err),
        None => Err(io::Error::new(
            io::ErrorKind::NotConnected,
            "no host endpoints",
        )),
    }
}

#[cfg(test)]
mod tests {
    use std::fs;

    use morino_protocol::{ChannelId, FrameKind, Limits, decode_payload, encode_payload};
    use morino_transport::remote_tls::{ClientKeyPair, RemoteServerIdentity};

    use super::*;

    fn temp_identity_dir(name: &str) -> std::path::PathBuf {
        let dir =
            std::env::temp_dir().join(format!("morino-paired-quic-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        dir
    }

    #[tokio::test]
    async fn paired_quic_enforces_pin_and_client_cert_and_multiplexes_lanes() {
        let dir = temp_identity_dir("mux");
        let server_id = RemoteServerIdentity::load_or_generate(&dir).unwrap();
        let (client_key, csr) = ClientKeyPair::generate().unwrap();
        let (client_cert, expected_fp) = server_id.issue_client_cert(&csr, "dev-quic").unwrap();

        let listener = PairedQuicListener::bind(
            SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 0),
            server_id.server_cert_der(),
            server_id.server_key_der(),
            server_id.ca_cert_der(),
        )
        .unwrap();
        let port = listener.local_addr().unwrap().port();

        let server_task = tokio::spawn(async move {
            // First incoming attempt is `bad_pin_client` which aborts on pin mismatch;
            // keep accepting until the valid mTLS client completes its handshake.
            let conn = loop {
                let incoming = listener.accept().await.expect("incoming quic peer");
                if let Ok(conn) = incoming.handshake().await {
                    break conn;
                }
            };
            assert_eq!(conn.client_fingerprint(), expected_fp);
            for idx in 0..3_u8 {
                let bidi = conn.accept_bi().await.expect("accept bidi stream");
                let (socket, relay) = loopback_tls::bridge(bidi).unwrap();
                let mut lane = socket.into_lane(Duration::from_secs(2)).unwrap();
                let bridge = tokio::spawn(relay);
                let lane = tokio::task::spawn_blocking(move || {
                    let frame = lane.receive_timeout(Duration::from_secs(2)).unwrap();
                    let (_, payload) = decode_payload(&frame, &Limits::default()).unwrap();
                    assert_eq!(payload, vec![idx + 1]);
                    let reply = encode_payload(
                        FrameKind::Event,
                        ChannelId::new(1),
                        &[idx + 10],
                        &Limits::default(),
                    )
                    .unwrap();
                    lane.send(&reply).unwrap();
                    lane
                })
                .await
                .unwrap();
                drop(lane);
                let _ = bridge.await;
            }
            conn
        });

        // Wrong pin must be rejected immediately by the live server.
        let bad_pin_client = PairedQuicClient::new(
            vec!["127.0.0.1".into()],
            port,
            [0x22; 32],
            client_cert.clone(),
            client_key.key_der(),
        )
        .unwrap();
        assert!(
            bad_pin_client
                .connect_business(Duration::from_secs(2))
                .await
                .is_err()
        );

        // Valid mTLS client connects and multiplexes business + 2 output streams on ONE connection.
        let client = PairedQuicClient::new(
            vec!["127.0.0.1".into()],
            port,
            server_id.pin_bytes(),
            client_cert,
            client_key.key_der(),
        )
        .unwrap();

        let mut biz = client
            .connect_business(Duration::from_secs(2))
            .await
            .unwrap();
        let req0 = encode_payload(
            FrameKind::Ping,
            ChannelId::CONTROL,
            &[1],
            &Limits::default(),
        )
        .unwrap();
        let resp0 = tokio::task::spawn_blocking(move || {
            biz.1.send(&req0).unwrap();
            let resp = biz.1.receive_timeout(Duration::from_secs(2)).unwrap();
            (biz, resp)
        })
        .await
        .unwrap()
        .1;
        assert_eq!(
            decode_payload(&resp0, &Limits::default()).unwrap().1,
            vec![10]
        );

        for idx in 1..3_u8 {
            let mut out = client
                .open_output_lane(Duration::from_secs(2))
                .await
                .unwrap();
            let req = encode_payload(
                FrameKind::Ping,
                ChannelId::CONTROL,
                &[idx + 1],
                &Limits::default(),
            )
            .unwrap();
            let resp = tokio::task::spawn_blocking(move || {
                out.send(&req).unwrap();
                let resp = out.receive_timeout(Duration::from_secs(2)).unwrap();
                (out, resp)
            })
            .await
            .unwrap()
            .1;
            assert_eq!(
                decode_payload(&resp, &Limits::default()).unwrap().1,
                vec![idx + 10]
            );
        }

        let server_conn = server_task.await.unwrap();
        // Revocation close propagates and prevents opening new multiplexed streams.
        server_conn.close(4003, b"device revoked");
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert!(
            client
                .open_output_lane(Duration::from_secs(1))
                .await
                .is_err()
        );

        client.close();
        let _ = fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn paired_quic_races_past_unreachable_endpoint_to_loopback() {
        let dir = temp_identity_dir("race");
        let server_id = RemoteServerIdentity::load_or_generate(&dir).unwrap();
        let (client_key, csr) = ClientKeyPair::generate().unwrap();
        let (client_cert, _) = server_id.issue_client_cert(&csr, "dev-race").unwrap();

        let listener = PairedQuicListener::bind(
            SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 0),
            server_id.server_cert_der(),
            server_id.server_key_der(),
            server_id.ca_cert_der(),
        )
        .unwrap();
        let port = listener.local_addr().unwrap().port();
        let client = PairedQuicClient::new(
            vec!["192.0.2.1".into(), "127.0.0.1".into()],
            port,
            server_id.pin_bytes(),
            client_cert,
            client_key.key_der(),
        )
        .unwrap();
        let accept_task = tokio::spawn(async move {
            let incoming = listener.accept().await.unwrap();
            let conn = incoming.handshake().await.unwrap();
            let _ = conn.accept_bi().await.unwrap();
        });
        let mut lane = client
            .connect_business(Duration::from_secs(2))
            .await
            .unwrap();
        // QUIC does not emit STREAM until bytes are written.
        let ping = encode_payload(
            FrameKind::Ping,
            ChannelId::CONTROL,
            &[42],
            &Limits::default(),
        )
        .unwrap();
        tokio::task::spawn_blocking(move || {
            lane.1.send(&ping).unwrap();
            lane
        })
        .await
        .unwrap();
        accept_task.await.unwrap();
        client.close();
        let _ = fs::remove_dir_all(&dir);
    }
}
