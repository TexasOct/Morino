//! TLS for same-user attachments bootstrapped over the private Unix lane.
//! Trust is scoped to one live listener, not to a hostname or system CA store.
use std::{
    future::Future, io, net::Ipv4Addr, os::unix::net::UnixStream, sync::Arc, time::Duration,
};

use rcgen::{
    BasicConstraints, CertificateParams, CertificateSigningRequestParams, DnType,
    ExtendedKeyUsagePurpose, IsCa, Issuer, KeyPair, KeyUsagePurpose,
};
use rustls::{
    ClientConfig, RootCertStore, ServerConfig,
    pki_types::{CertificateDer, CertificateSigningRequestDer, PrivatePkcs8KeyDer, ServerName},
    server::WebPkiClientVerifier,
};
use tokio::{
    io::{AsyncRead, AsyncWrite},
    net::TcpStream,
    task::JoinHandle,
};
use tokio_rustls::{TlsAcceptor, TlsConnector, server::TlsStream};

use crate::{
    lane::{DuplexTransport, FrameLane},
    lanes::UnixTransport,
    transport::{Transport, TransportError},
};

const ALPN: &[u8] = b"morino-local-tls/1";
const SERVER_NAME: &str = "localhost";
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(4);
const MAX_CSR_BYTES: usize = 2048;

pub struct Server {
    acceptor: TlsAcceptor,
    server_cert: CertificateDer<'static>,
    client_ca: Issuer<'static, KeyPair>,
}

impl Server {
    /// Generate fresh, unrelated server and client trust on every activation.
    pub fn generate() -> io::Result<Self> {
        let server_key = KeyPair::generate().map_err(io::Error::other)?;
        let mut params =
            CertificateParams::new(vec![SERVER_NAME.into()]).map_err(io::Error::other)?;
        params
            .distinguished_name
            .push(DnType::CommonName, "Morino loopback server");
        params.key_usages = vec![KeyUsagePurpose::DigitalSignature];
        params.extended_key_usages = vec![ExtendedKeyUsagePurpose::ServerAuth];
        let server_cert = params
            .self_signed(&server_key)
            .map_err(io::Error::other)?
            .der()
            .clone();

        let ca_key = KeyPair::generate().map_err(io::Error::other)?;
        let mut params = CertificateParams::default();
        params
            .distinguished_name
            .push(DnType::CommonName, "Morino loopback client authority");
        params.is_ca = IsCa::Ca(BasicConstraints::Constrained(0));
        params.key_usages = vec![KeyUsagePurpose::KeyCertSign];
        let ca = params.self_signed(&ca_key).map_err(io::Error::other)?;
        let client_ca = Issuer::new(params, ca_key);
        let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
        let verifier = WebPkiClientVerifier::builder_with_provider(
            Arc::new(trust(ca.der().clone())?),
            provider.clone(),
        )
        .build()
        .map_err(io::Error::other)?;
        let mut config = ServerConfig::builder_with_provider(provider)
            .with_protocol_versions(&[&rustls::version::TLS13])
            .map_err(io::Error::other)?
            .with_client_cert_verifier(verifier)
            .with_single_cert(
                vec![server_cert.clone()],
                PrivatePkcs8KeyDer::from(server_key.serialize_der()).into(),
            )
            .map_err(io::Error::other)?;
        config.alpn_protocols = vec![ALPN.to_vec()];
        config.send_tls13_tickets = 0;
        Ok(Self {
            acceptor: TlsAcceptor::from(Arc::new(config)),
            server_cert,
            client_ca,
        })
    }

    pub fn acceptor(&self) -> Acceptor {
        Acceptor(self.acceptor.clone())
    }

    pub fn certificate(&self) -> &[u8] {
        self.server_cert.as_ref()
    }

    /// Verify proof of possession, then issue a client-only leaf. No requested
    /// names, usages or extensions are copied into the signed certificate.
    pub fn issue(&self, request: &[u8]) -> io::Result<Vec<u8>> {
        if request.len() > MAX_CSR_BYTES {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "local TLS certificate request is too large",
            ));
        }
        let csr =
            CertificateSigningRequestParams::from_der(&CertificateSigningRequestDer::from(request))
                .map_err(io::Error::other)?;
        let mut params = CertificateParams::default();
        params
            .distinguished_name
            .push(DnType::CommonName, "Morino loopback client");
        params.key_usages = vec![KeyUsagePurpose::DigitalSignature];
        params.extended_key_usages = vec![ExtendedKeyUsagePurpose::ClientAuth];
        let cert = params
            .signed_by(&csr.public_key, &self.client_ca)
            .map_err(io::Error::other)?;
        Ok(cert.der().as_ref().to_vec())
    }
}

fn trust(cert: CertificateDer<'static>) -> io::Result<RootCertStore> {
    let mut roots = RootCertStore::empty();
    roots.add(cert).map_err(io::Error::other)?;
    Ok(roots)
}

#[derive(Clone)]
pub struct Acceptor(TlsAcceptor);

impl Acceptor {
    pub async fn accept(&self, socket: TcpStream) -> io::Result<TlsStream<TcpStream>> {
        let stream = tokio::time::timeout(HANDSHAKE_TIMEOUT, self.0.accept(socket)).await??;
        require_alpn(stream.get_ref().1.alpn_protocol())?;
        Ok(stream)
    }
}

fn require_alpn(protocol: Option<&[u8]>) -> io::Result<()> {
    if protocol != Some(ALPN) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "unexpected loopback TLS protocol",
        ));
    }
    Ok(())
}

pub struct ClientKey(KeyPair);

impl ClientKey {
    pub fn generate() -> io::Result<(Self, Vec<u8>)> {
        let key = KeyPair::generate().map_err(io::Error::other)?;
        let csr = CertificateParams::default()
            .serialize_request(&key)
            .map_err(io::Error::other)?;
        Ok((Self(key), csr.der().as_ref().to_vec()))
    }

    pub fn enroll(
        self,
        port: u16,
        server_cert: Vec<u8>,
        client_cert: Vec<u8>,
    ) -> io::Result<Client> {
        if port == 0 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "invalid loopback TLS port",
            ));
        }
        let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
        let mut config = ClientConfig::builder_with_provider(provider)
            .with_protocol_versions(&[&rustls::version::TLS13])
            .map_err(io::Error::other)?
            .with_root_certificates(trust(server_cert.into())?)
            .with_client_auth_cert(
                vec![client_cert.into()],
                PrivatePkcs8KeyDer::from(self.0.serialize_der()).into(),
            )
            .map_err(io::Error::other)?;
        config.alpn_protocols = vec![ALPN.to_vec()];
        config.resumption = rustls::client::Resumption::disabled();
        Ok(Client {
            port,
            connector: TlsConnector::from(Arc::new(config)),
        })
    }
}

#[derive(Clone)]
pub struct Client {
    port: u16,
    connector: TlsConnector,
}

impl Client {
    pub async fn connect(&self, write_timeout: Duration) -> Result<FrameLane, TransportError> {
        let stream = tokio::time::timeout(HANDSHAKE_TIMEOUT, async {
            let socket = TcpStream::connect((Ipv4Addr::LOCALHOST, self.port)).await?;
            self.connector
                .connect(
                    ServerName::try_from(SERVER_NAME).expect("valid TLS name"),
                    socket,
                )
                .await
        })
        .await
        .map_err(|_| TransportError::Timeout)??;
        require_alpn(stream.get_ref().1.alpn_protocol())?;
        let (socket, relay) = bridge(stream)?;
        let mut lane = socket.into_lane(write_timeout)?;
        lane.cancel = Box::new(ClientCancel {
            native: lane.cancel,
            relay: tokio::spawn(relay),
        });
        Ok(lane)
    }
}

/// Reuse the native split/cancel-safe frame drivers over an unnamed in-process
/// socket pair. Only rustls handles the network stream. The caller owns the
/// relay lifetime; copy uses bounded buffers and preserves half-close.
pub fn bridge<T: AsyncRead + AsyncWrite + Unpin + Send + 'static>(
    mut tls: T,
) -> io::Result<(
    UnixTransport,
    impl Future<Output = io::Result<()>> + Send + 'static,
)> {
    let (socket, relay) = UnixStream::pair()?;
    relay.set_nonblocking(true)?;
    let mut relay = tokio::net::UnixStream::from_std(relay)?;
    Ok((UnixTransport::from_stream(socket), async move {
        tokio::io::copy_bidirectional(&mut relay, &mut tls)
            .await
            .map(|_| ())
    }))
}

struct ClientCancel {
    native: Box<dyn Transport>,
    relay: JoinHandle<io::Result<()>>,
}

impl Transport for ClientCancel {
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

impl Drop for ClientCancel {
    fn drop(&mut self) {
        let _ = self.shutdown();
    }
}

#[cfg(test)]
mod tests {
    use std::{net::Ipv4Addr, sync::Arc, time::Duration};

    use rustls::ClientConfig;
    use tokio::net::TcpListener;
    use tokio_rustls::TlsConnector;

    use super::{ALPN, Client, ClientKey, HANDSHAKE_TIMEOUT, Server, trust};

    async fn accepted(listener: &TcpListener, server: &Server, client: Client) -> bool {
        let accept = async {
            let (socket, _) = tokio::time::timeout(HANDSHAKE_TIMEOUT, listener.accept())
                .await
                .expect("the TLS client dials the listener")
                .unwrap();
            server.acceptor().accept(socket).await.is_ok()
        };
        // TLS 1.3 clients can finish their side of the handshake before seeing a
        // server rejection. Assert admission at the server's application boundary.
        let (accepted, _) = tokio::join!(accept, client.connect(Duration::from_secs(2)));
        accepted
    }

    #[tokio::test]
    async fn secure_listener_requires_mutually_trusted_certificate_identities() {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let server = Server::generate().unwrap();
        let other = Server::generate().unwrap();
        let enroll = |root: &Server, issuer: &Server| {
            let (key, csr) = ClientKey::generate().unwrap();
            key.enroll(
                port,
                root.certificate().to_vec(),
                issuer.issue(&csr).unwrap(),
            )
            .unwrap()
        };
        assert!(accepted(&listener, &server, enroll(&server, &server)).await);
        assert!(!accepted(&listener, &server, enroll(&other, &server)).await);
        assert!(!accepted(&listener, &server, enroll(&server, &other)).await);

        let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
        let mut config = ClientConfig::builder_with_provider(provider)
            .with_protocol_versions(&[&rustls::version::TLS13])
            .unwrap()
            .with_root_certificates(trust(server.server_cert.clone()).unwrap())
            .with_no_client_auth();
        config.alpn_protocols = vec![ALPN.to_vec()];
        let no_certificate = Client {
            port,
            connector: TlsConnector::from(Arc::new(config)),
        };
        assert!(!accepted(&listener, &server, no_certificate).await);
    }
}
