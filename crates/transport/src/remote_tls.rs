//! Remote TLS 1.3 transport with server SPKI pinning and per-device mTLS certificates.
//!
//! Two ALPN protocols share the same TLS 1.3 listener:
//! - `morino-pair/1`: unauthenticated client certificate allowed, server verified via
//!   pinned SPKI; carries the single-use pairing request/response exchange.
//! - `morino-remote-tls/1`: mutual TLS required; only leaves signed by the daemon's
//!   persistent client CA reach application framing.
use std::{
    fmt::Write as _,
    fs::{self, OpenOptions},
    future::Future,
    io,
    net::{IpAddr, SocketAddr},
    os::unix::fs::{OpenOptionsExt, PermissionsExt},
    path::Path,
    pin::Pin,
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
    },
    time::Duration,
};

use rcgen::{
    BasicConstraints, CertificateParams, CertificateSigningRequestParams, DnType,
    ExtendedKeyUsagePurpose, IsCa, Issuer, KeyPair, KeyUsagePurpose, PKCS_ECDSA_P256_SHA256,
};
use rustls::{
    ClientConfig, DigitallySignedStruct, RootCertStore, ServerConfig, SignatureScheme,
    client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier},
    crypto::{CryptoProvider, verify_tls12_signature, verify_tls13_signature},
    pki_types::{
        CertificateDer, CertificateSigningRequestDer, PrivateKeyDer, PrivatePkcs8KeyDer,
        ServerName, UnixTime,
    },
    server::WebPkiClientVerifier,
};
use tokio::{
    io::{AsyncRead, AsyncWrite, AsyncWriteExt as _},
    net::TcpStream,
    task::{JoinHandle, JoinSet},
};
use tokio_rustls::{TlsAcceptor, TlsConnector};
pub use tokio_rustls::{client, server};

use crate::{
    lane::{DuplexTransport, FrameLane},
    loopback_tls,
    transport::{Transport, TransportError},
};

pub const BUSINESS_ALPN: &[u8] = b"morino-remote-tls/1";
pub const PAIRING_ALPN: &[u8] = b"morino-pair/1";

const SERVER_NAME: &str = "morino";
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(6);
const MAX_CSR_BYTES: usize = 2048;

const SERVER_KEY_FILE: &str = "server-key.der";
const SERVER_CERT_FILE: &str = "server-cert.der";
const CA_KEY_FILE: &str = "ca-key.der";
const CA_CERT_FILE: &str = "ca-cert.der";

const CA_COMMON_NAME: &str = "Morino remote client authority";

/// FIPS 180-4 SHA-256 digest (no extra crate dependency).
pub fn sha256(data: &[u8]) -> [u8; 32] {
    const K: [u32; 64] = [
        0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4,
        0xab1c5ed5, 0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe,
        0x9bdc06a7, 0xc19bf174, 0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f,
        0x4a7484aa, 0x5cb0a9dc, 0x76f988da, 0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7,
        0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967, 0x27b70a85, 0x2e1b2138, 0x4d2c6dfc,
        0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85, 0xa2bfe8a1, 0xa81a664b,
        0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070, 0x19a4c116,
        0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
        0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7,
        0xc67178f2,
    ];
    let mut h: [u32; 8] = [
        0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab,
        0x5be0cd19,
    ];
    let bit_len = (data.len() as u64).wrapping_mul(8);
    let mut padded = Vec::with_capacity((data.len() + 9).div_ceil(64) * 64);
    padded.extend_from_slice(data);
    padded.push(0x80);
    while padded.len() % 64 != 56 {
        padded.push(0);
    }
    padded.extend_from_slice(&bit_len.to_be_bytes());
    for chunk in padded.as_chunks::<64>().0 {
        let mut w = [0u32; 64];
        for (i, word) in chunk.as_chunks::<4>().0.iter().enumerate() {
            w[i] = u32::from_be_bytes(*word);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16]
                .wrapping_add(s0)
                .wrapping_add(w[i - 7])
                .wrapping_add(s1);
        }
        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut hh] = h;
        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let temp1 = hh
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(K[i])
                .wrapping_add(w[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let temp2 = s0.wrapping_add(maj);
            hh = g;
            g = f;
            f = e;
            e = d.wrapping_add(temp1);
            d = c;
            c = b;
            b = a;
            a = temp1.wrapping_add(temp2);
        }
        h[0] = h[0].wrapping_add(a);
        h[1] = h[1].wrapping_add(b);
        h[2] = h[2].wrapping_add(c);
        h[3] = h[3].wrapping_add(d);
        h[4] = h[4].wrapping_add(e);
        h[5] = h[5].wrapping_add(f);
        h[6] = h[6].wrapping_add(g);
        h[7] = h[7].wrapping_add(hh);
    }
    let mut out = [0u8; 32];
    for (i, word) in h.iter().enumerate() {
        out[i * 4..i * 4 + 4].copy_from_slice(&word.to_be_bytes());
    }
    out
}

pub fn hex_encode(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        write!(out, "{byte:02x}").expect("writing to String cannot fail");
    }
    out
}

pub fn parse_pin_hex(text: &str) -> io::Result<[u8; 32]> {
    let hex = text.trim().strip_prefix("sha256:").unwrap_or(text.trim());
    if hex.len() != 64 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "server pin must be 64 hex characters",
        ));
    }
    let mut out = [0u8; 32];
    let bytes = hex.as_bytes();
    for i in 0..32 {
        out[i] = (nibble(bytes[i * 2])? << 4) | nibble(bytes[i * 2 + 1])?;
    }
    Ok(out)
}

fn nibble(b: u8) -> io::Result<u8> {
    match b {
        b'0'..=b'9' => Ok(b - b'0'),
        b'a'..=b'f' => Ok(b - b'a' + 10),
        b'A'..=b'F' => Ok(b - b'A' + 10),
        _ => Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "invalid hex character in server pin",
        )),
    }
}

pub fn cert_sha256(cert_der: &[u8]) -> [u8; 32] {
    sha256(cert_der)
}

/// Extract `tbsCertificate.subjectPublicKeyInfo` from a DER X.509 certificate and return its SHA-256.
pub fn spki_sha256(cert_der: &[u8]) -> io::Result<[u8; 32]> {
    let (_, cert_body, rest) = read_der_tlv(cert_der)?;
    if !rest.is_empty() {
        return Err(der_err("trailing bytes after X.509 certificate"));
    }
    let (tbs_tag, tbs_body, _) = read_der_tlv(cert_body)?;
    if tbs_tag != 0x30 {
        return Err(der_err("tbsCertificate is not a SEQUENCE"));
    }
    let mut cursor = tbs_body;
    // Optional [0] EXPLICIT version
    if cursor.first() == Some(&0xa0) {
        let (_, _, next) = read_der_tlv(cursor)?;
        cursor = next;
    }
    // Skip serialNumber, signature, issuer, validity, subject (5 fields).
    for _ in 0..5 {
        let (_, _, next) = read_der_tlv(cursor)?;
        cursor = next;
    }
    // 6th field is subjectPublicKeyInfo; hash its full TLV encoding.
    let (spki_tlv, _) = split_der_tlv(cursor)?;
    Ok(sha256(spki_tlv))
}

fn der_err(msg: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, msg)
}

fn split_der_tlv(input: &[u8]) -> io::Result<(&[u8], &[u8])> {
    let (_, body, rest) = read_der_tlv(input)?;
    let header_len = input.len() - body.len() - rest.len();
    Ok((&input[..header_len + body.len()], rest))
}

fn read_der_tlv(input: &[u8]) -> io::Result<(u8, &[u8], &[u8])> {
    if input.len() < 2 {
        return Err(der_err("truncated DER TLV"));
    }
    let tag = input[0];
    let len_byte = input[1];
    let (len, offset) = if len_byte & 0x80 == 0 {
        (len_byte as usize, 2)
    } else {
        let num = (len_byte & 0x7f) as usize;
        if num == 0 || num > 4 || input.len() < 2 + num {
            return Err(der_err("invalid DER length"));
        }
        let mut len = 0usize;
        for &b in &input[2..2 + num] {
            len = (len << 8) | b as usize;
        }
        (len, 2 + num)
    };
    let end = offset
        .checked_add(len)
        .filter(|&end| end <= input.len())
        .ok_or_else(|| der_err("DER value out of bounds"))?;
    Ok((tag, &input[offset..end], &input[end..]))
}

fn constant_time_eq(a: &[u8; 32], b: &[u8; 32]) -> bool {
    let mut diff = 0u8;
    for i in 0..32 {
        diff |= a[i] ^ b[i];
    }
    diff == 0
}

fn client_ca_params() -> CertificateParams {
    let mut params = CertificateParams::default();
    params
        .distinguished_name
        .push(DnType::CommonName, CA_COMMON_NAME);
    params.is_ca = IsCa::Ca(BasicConstraints::Constrained(0));
    params.key_usages = vec![KeyUsagePurpose::KeyCertSign];
    params
}

fn write_private_file(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let tmp = path.with_extension("tmp");
    let _ = fs::remove_file(&tmp);
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&tmp)?;
    use std::io::Write as _;
    file.write_all(bytes)?;
    file.sync_all()?;
    drop(file);
    fs::rename(&tmp, path)?;
    Ok(())
}

/// Persistent server TLS identity and client-issuing CA owned by the daemon.
pub struct RemoteServerIdentity {
    acceptor: TlsAcceptor,
    server_cert: CertificateDer<'static>,
    server_key_der: Vec<u8>,
    ca_cert_der: Vec<u8>,
    pin: [u8; 32],
    client_ca: Issuer<'static, KeyPair>,
}

impl RemoteServerIdentity {
    pub fn load_or_generate(dir: &Path) -> io::Result<Self> {
        fs::create_dir_all(dir)?;
        let _ = fs::set_permissions(dir, PermissionsExt::from_mode(0o700));
        let server_key_path = dir.join(SERVER_KEY_FILE);
        let server_cert_path = dir.join(SERVER_CERT_FILE);
        let ca_key_path = dir.join(CA_KEY_FILE);
        let ca_cert_path = dir.join(CA_CERT_FILE);

        let (server_key_der, server_cert_der, ca_key_der, ca_cert_der) = if server_key_path
            .is_file()
            && server_cert_path.is_file()
            && ca_key_path.is_file()
            && ca_cert_path.is_file()
        {
            (
                fs::read(&server_key_path)?,
                fs::read(&server_cert_path)?,
                fs::read(&ca_key_path)?,
                fs::read(&ca_cert_path)?,
            )
        } else {
            let server_key =
                KeyPair::generate_for(&PKCS_ECDSA_P256_SHA256).map_err(io::Error::other)?;
            let mut params =
                CertificateParams::new(vec![SERVER_NAME.into()]).map_err(io::Error::other)?;
            params
                .distinguished_name
                .push(DnType::CommonName, "Morino remote server");
            params.key_usages = vec![KeyUsagePurpose::DigitalSignature];
            params.extended_key_usages = vec![ExtendedKeyUsagePurpose::ServerAuth];
            let server_cert = params
                .self_signed(&server_key)
                .map_err(io::Error::other)?
                .der()
                .as_ref()
                .to_vec();
            let server_key_der = server_key.serialize_der();

            let ca_key =
                KeyPair::generate_for(&PKCS_ECDSA_P256_SHA256).map_err(io::Error::other)?;
            let ca_cert = client_ca_params()
                .self_signed(&ca_key)
                .map_err(io::Error::other)?
                .der()
                .as_ref()
                .to_vec();
            let ca_key_der = ca_key.serialize_der();

            write_private_file(&server_key_path, &server_key_der)?;
            write_private_file(&server_cert_path, &server_cert)?;
            write_private_file(&ca_key_path, &ca_key_der)?;
            write_private_file(&ca_cert_path, &ca_cert)?;
            (server_key_der, server_cert, ca_key_der, ca_cert)
        };

        let pin = spki_sha256(&server_cert_der)?;
        let server_cert = CertificateDer::from(server_cert_der);
        let ca_cert = CertificateDer::from(ca_cert_der.clone());
        let ca_key = KeyPair::from_der_and_sign_algo(
            &PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(ca_key_der)),
            &PKCS_ECDSA_P256_SHA256,
        )
        .map_err(io::Error::other)?;
        let client_ca = Issuer::new(client_ca_params(), ca_key);

        let mut roots = RootCertStore::empty();
        roots.add(ca_cert).map_err(io::Error::other)?;
        let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
        let verifier =
            WebPkiClientVerifier::builder_with_provider(Arc::new(roots), provider.clone())
                .allow_unauthenticated()
                .build()
                .map_err(io::Error::other)?;
        let mut config = ServerConfig::builder_with_provider(provider)
            .with_protocol_versions(&[&rustls::version::TLS13])
            .map_err(io::Error::other)?
            .with_client_cert_verifier(verifier)
            .with_single_cert(
                vec![server_cert.clone()],
                PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(server_key_der.clone())),
            )
            .map_err(io::Error::other)?;
        config.alpn_protocols = vec![BUSINESS_ALPN.to_vec(), PAIRING_ALPN.to_vec()];
        config.send_tls13_tickets = 0;

        Ok(Self {
            acceptor: TlsAcceptor::from(Arc::new(config)),
            server_cert,
            server_key_der,
            ca_cert_der,
            pin,
            client_ca,
        })
    }

    pub fn pin_bytes(&self) -> [u8; 32] {
        self.pin
    }

    pub fn pin_hex(&self) -> String {
        format!("sha256:{}", hex_encode(&self.pin))
    }

    pub fn server_cert_der(&self) -> &[u8] {
        self.server_cert.as_ref()
    }

    pub fn server_key_der(&self) -> &[u8] {
        &self.server_key_der
    }

    pub fn ca_cert_der(&self) -> &[u8] {
        &self.ca_cert_der
    }

    pub fn acceptor(&self) -> RemoteAcceptor {
        RemoteAcceptor(self.acceptor.clone())
    }

    /// Verify CSR proof-of-possession and sign a client-only leaf certificate.
    /// Returns `(cert_der, sha256_fingerprint_hex)`.
    pub fn issue_client_cert(
        &self,
        csr_der: &[u8],
        device_id: &str,
    ) -> io::Result<(Vec<u8>, String)> {
        if csr_der.len() > MAX_CSR_BYTES {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "pairing CSR is too large",
            ));
        }
        let csr =
            CertificateSigningRequestParams::from_der(&CertificateSigningRequestDer::from(csr_der))
                .map_err(io::Error::other)?;
        let mut params = CertificateParams::default();
        params
            .distinguished_name
            .push(DnType::CommonName, format!("morino-device:{device_id}"));
        params.key_usages = vec![KeyUsagePurpose::DigitalSignature];
        params.extended_key_usages = vec![ExtendedKeyUsagePurpose::ClientAuth];
        let cert = params
            .signed_by(&csr.public_key, &self.client_ca)
            .map_err(io::Error::other)?;
        let der = cert.der().as_ref().to_vec();
        let fingerprint = hex_encode(&cert_sha256(&der));
        Ok((der, fingerprint))
    }
}

/// Byte stream capable of carrying Morino's inner TLS 1.3 handshake.
pub trait AsyncStream: AsyncRead + AsyncWrite + Unpin + Send + 'static {}

impl<T: AsyncRead + AsyncWrite + Unpin + Send + 'static> AsyncStream for T {}

/// Type-erased async byte stream returned by direct TCP or relay connectors.
pub type BoxedAsyncStream = Box<dyn AsyncStream>;

/// Which inner ALPN exchange the relay stream will carry.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RelayDialPurpose {
    Business,
    Pairing,
}

/// Pluggable relay transport seam used by Happy Eyeballs TLS dialing.
///
/// The relay only provides a raw bidirectional byte pipe; server SPKI pinning
/// and per-device mTLS still run end-to-end inside that pipe.
pub trait RelayConnector: Send + Sync + 'static {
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

pub enum AcceptedRemote {
    Business {
        stream: server::TlsStream<BoxedAsyncStream>,
        client_fingerprint: String,
    },
    Pairing {
        stream: server::TlsStream<BoxedAsyncStream>,
    },
}

#[derive(Clone)]
pub struct RemoteAcceptor(TlsAcceptor);

impl RemoteAcceptor {
    pub async fn accept(&self, socket: TcpStream) -> io::Result<AcceptedRemote> {
        self.accept_stream(socket).await
    }

    pub async fn accept_stream<S: AsyncStream>(&self, stream: S) -> io::Result<AcceptedRemote> {
        let boxed: BoxedAsyncStream = Box::new(stream);
        let stream = tokio::time::timeout(HANDSHAKE_TIMEOUT, self.0.accept(boxed)).await??;
        let conn = stream.get_ref().1;
        match conn.alpn_protocol() {
            Some(BUSINESS_ALPN) => {
                let leaf = conn
                    .peer_certificates()
                    .and_then(|certs| certs.first())
                    .ok_or_else(|| {
                        io::Error::new(
                            io::ErrorKind::PermissionDenied,
                            "remote business connection requires a paired client certificate",
                        )
                    })?;
                let client_fingerprint = hex_encode(&cert_sha256(leaf.as_ref()));
                Ok(AcceptedRemote::Business {
                    stream,
                    client_fingerprint,
                })
            }
            Some(PAIRING_ALPN) => Ok(AcceptedRemote::Pairing { stream }),
            _ => Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "unexpected remote TLS ALPN protocol",
            )),
        }
    }
}

#[derive(Debug)]
struct PinnedServerVerifier {
    expected_pin: [u8; 32],
    provider: Arc<CryptoProvider>,
}

impl ServerCertVerifier for PinnedServerVerifier {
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
        if !constant_time_eq(&actual, &self.expected_pin) {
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

pub struct ClientKeyPair(KeyPair);

impl ClientKeyPair {
    pub fn generate() -> io::Result<(Self, Vec<u8>)> {
        let key = KeyPair::generate_for(&PKCS_ECDSA_P256_SHA256).map_err(io::Error::other)?;
        let csr = CertificateParams::default()
            .serialize_request(&key)
            .map_err(io::Error::other)?;
        Ok((Self(key), csr.der().as_ref().to_vec()))
    }

    pub fn key_der(&self) -> Vec<u8> {
        self.0.serialize_der()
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

/// Monotonic network-path generation; incremented whenever a host switches network
/// interfaces so stale sticky endpoints are immediately bypassed on reconnect.
static NETWORK_GENERATION: AtomicU64 = AtomicU64::new(0);

/// Invalidate cached sticky preferred endpoints across all [`PairedClient`] instances.
pub fn notify_network_changed() -> u64 {
    NETWORK_GENERATION
        .fetch_add(1, Ordering::AcqRel)
        .wrapping_add(1)
}

/// Current monotonic network-path generation used to invalidate stale sticky endpoints.
pub fn current_network_generation() -> u64 {
    NETWORK_GENERATION.load(Ordering::Acquire)
}

/// Enable TCP_NODELAY and kernel TCP keepalive probes (15s idle, 5s interval, 3 probes).
pub fn configure_tcp_keepalive(stream: &TcpStream) {
    let _ = stream.set_nodelay(true);
    #[cfg(unix)]
    {
        use std::os::unix::io::AsRawFd;
        let fd = stream.as_raw_fd();
        let enable: libc::c_int = 1;
        let idle: libc::c_int = 15;
        let interval: libc::c_int = 5;
        let count: libc::c_int = 3;
        unsafe {
            let _ = libc::setsockopt(
                fd,
                libc::SOL_SOCKET,
                libc::SO_KEEPALIVE,
                (&enable as *const libc::c_int).cast(),
                std::mem::size_of::<libc::c_int>() as libc::socklen_t,
            );
            #[cfg(any(target_os = "macos", target_os = "ios"))]
            let idle_opt = libc::TCP_KEEPALIVE;
            #[cfg(any(target_os = "linux", target_os = "android"))]
            let idle_opt = libc::TCP_KEEPIDLE;
            #[cfg(any(
                target_os = "macos",
                target_os = "ios",
                target_os = "linux",
                target_os = "android"
            ))]
            let _ = libc::setsockopt(
                fd,
                libc::IPPROTO_TCP,
                idle_opt,
                (&idle as *const libc::c_int).cast(),
                std::mem::size_of::<libc::c_int>() as libc::socklen_t,
            );
            #[cfg(any(
                target_os = "macos",
                target_os = "ios",
                target_os = "linux",
                target_os = "android"
            ))]
            {
                let _ = libc::setsockopt(
                    fd,
                    libc::IPPROTO_TCP,
                    libc::TCP_KEEPINTVL,
                    (&interval as *const libc::c_int).cast(),
                    std::mem::size_of::<libc::c_int>() as libc::socklen_t,
                );
                let _ = libc::setsockopt(
                    fd,
                    libc::IPPROTO_TCP,
                    libc::TCP_KEEPCNT,
                    (&count as *const libc::c_int).cast(),
                    std::mem::size_of::<libc::c_int>() as libc::socklen_t,
                );
            }
        }
    }
    #[cfg(windows)]
    {
        use std::os::windows::io::AsRawSocket;

        #[repr(C)]
        struct TcpKeepalive {
            onoff: u32,
            keepalivetime: u32,
            keepaliveinterval: u32,
        }

        const SIO_KEEPALIVE_VALS: u32 = 0x9800_0004;

        #[link(name = "ws2_32")]
        unsafe extern "system" {
            fn WSAIoctl(
                s: usize,
                io_control_code: u32,
                in_buffer: *mut core::ffi::c_void,
                in_buffer_len: u32,
                out_buffer: *mut core::ffi::c_void,
                out_buffer_len: u32,
                bytes_returned: *mut u32,
                overlapped: *mut core::ffi::c_void,
                completion_routine: *mut core::ffi::c_void,
            ) -> i32;
        }

        let mut vals = TcpKeepalive {
            onoff: 1,
            keepalivetime: 15_000,
            keepaliveinterval: 5_000,
        };
        let mut bytes_returned = 0_u32;
        // SAFETY: `vals` outlives the synchronous ioctl and matches Windows `tcp_keepalive` layout.
        unsafe {
            let _ = WSAIoctl(
                stream.as_raw_socket() as usize,
                SIO_KEEPALIVE_VALS,
                (&mut vals as *mut TcpKeepalive).cast(),
                std::mem::size_of::<TcpKeepalive>() as u32,
                std::ptr::null_mut(),
                0,
                &mut bytes_returned,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            );
        }
    }
}

#[cfg(test)]
async fn race_endpoints<T, F, Fut>(
    endpoints: &[String],
    port: u16,
    preferred: Option<&str>,
    dial: F,
) -> io::Result<(String, T)>
where
    T: Send + 'static,
    F: Fn(String, u16, Duration) -> Fut + Clone + Send + 'static,
    Fut: std::future::Future<Output = io::Result<T>> + Send + 'static,
{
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
        let dial = dial.clone();
        set.spawn(async move {
            if let Some(delay) = stagger {
                tokio::time::sleep(delay).await;
            }
            dial(ep.clone(), port, timeout)
                .await
                .map(|value| (ep.clone(), value))
                .map_err(|error| (ep, error))
        });
    }

    let mut best_err: Option<(u8, String, io::Error)> = None;
    while let Some(joined) = set.join_next().await {
        match joined {
            Ok(Ok(value)) => {
                set.abort_all();
                return Ok(value);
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

async fn dial_tcp(ep: &str, port: u16, timeout: Duration) -> io::Result<TcpStream> {
    let result = if let Ok(ip) = ep.parse::<IpAddr>() {
        let addr = SocketAddr::new(ip, port);
        tokio::time::timeout(timeout, TcpStream::connect(addr)).await
    } else {
        tokio::time::timeout(timeout, TcpStream::connect((ep, port))).await
    };
    match result {
        Ok(Ok(stream)) => {
            configure_tcp_keepalive(&stream);
            Ok(stream)
        }
        Ok(Err(error)) => Err(error),
        Err(_) => Err(io::Error::new(
            io::ErrorKind::TimedOut,
            "connection timed out",
        )),
    }
}

const RELAY_WINNER_LABEL: &str = "relay";
const RELAY_STAGGER_STEP: Duration = Duration::from_millis(250);

/// Named relay connector for multi-relay staggered Happy Eyeballs racing.
#[derive(Clone)]
pub struct NamedRelayConnector {
    pub endpoint_id: String,
    pub label: String,
    pub priority: u16,
    pub connector: Arc<dyn RelayConnector>,
}

/// Identifies which candidate won a direct or multi-relay race.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum DialWinner {
    Direct(String),
    Relay { endpoint_id: String, label: String },
}

fn build_pairing_tls_connector(expected_pin: [u8; 32]) -> io::Result<TlsConnector> {
    let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    let verifier = Arc::new(PinnedServerVerifier {
        expected_pin,
        provider: provider.clone(),
    });
    let mut config = ClientConfig::builder_with_provider(provider)
        .with_protocol_versions(&[&rustls::version::TLS13])
        .map_err(io::Error::other)?
        .dangerous()
        .with_custom_certificate_verifier(verifier)
        .with_no_client_auth();
    config.alpn_protocols = vec![PAIRING_ALPN.to_vec()];
    config.resumption = rustls::client::Resumption::disabled();
    Ok(TlsConnector::from(Arc::new(config)))
}

async fn race_named_relays(
    relays: &[NamedRelayConnector],
    connector: TlsConnector,
    expected_alpn: &'static [u8],
    purpose: RelayDialPurpose,
    initial_delay: Duration,
) -> io::Result<(DialWinner, client::TlsStream<BoxedAsyncStream>)> {
    if relays.is_empty() {
        return Err(io::Error::new(
            io::ErrorKind::NotConnected,
            "no relay connectors",
        ));
    }
    let mut ordered = relays.to_vec();
    ordered.sort_by(|a, b| (a.priority, &a.endpoint_id).cmp(&(b.priority, &b.endpoint_id)));
    let mut set = JoinSet::new();
    for (idx, entry) in ordered.into_iter().enumerate() {
        let delay = initial_delay + RELAY_STAGGER_STEP.saturating_mul(idx as u32);
        let connector = connector.clone();
        set.spawn(async move {
            if !delay.is_zero() {
                tokio::time::sleep(delay).await;
            }
            let result = async {
                let raw_stream =
                    tokio::time::timeout(Duration::from_secs(12), entry.connector.dial(purpose))
                        .await
                        .map_err(|_| {
                            io::Error::new(io::ErrorKind::TimedOut, "relay dial timed out")
                        })??;
                let stream = tokio::time::timeout(
                    HANDSHAKE_TIMEOUT,
                    connector.connect(
                        ServerName::try_from(SERVER_NAME).expect("valid server name"),
                        raw_stream,
                    ),
                )
                .await
                .map_err(|_| {
                    io::Error::new(io::ErrorKind::TimedOut, "relay TLS handshake timed out")
                })??;
                if stream.get_ref().1.alpn_protocol() != Some(expected_alpn) {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        "unexpected remote TLS ALPN protocol",
                    ));
                }
                Ok::<_, io::Error>(stream)
            }
            .await;
            result
                .map(|stream| {
                    (
                        DialWinner::Relay {
                            endpoint_id: entry.endpoint_id.clone(),
                            label: entry.label.clone(),
                        },
                        stream,
                    )
                })
                .map_err(|error| (entry.endpoint_id, error))
        });
    }
    let mut best_err: Option<(u8, String, io::Error)> = None;
    while let Some(joined) = set.join_next().await {
        match joined {
            Ok(Ok(value)) => {
                set.abort_all();
                return Ok(value);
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
            Err(io::Error::new(err.kind(), format!("relay {ep}: {err}")))
        }
        Some((_, _, err)) => Err(err),
        None => Err(io::Error::new(
            io::ErrorKind::NotConnected,
            "no relay connectors",
        )),
    }
}

/// Race the full TCP + TLS 1.3 + SPKI-pin + ALPN handshake across direct endpoints
/// (and optionally a delayed relay connector) so a TUN/proxy that ACKs raw TCP SYN
/// to a fake or unreachable IP cannot win the race and abort the real host.
async fn connect_tls_first(
    endpoints: &[String],
    port: u16,
    preferred: Option<&str>,
    connector: TlsConnector,
    expected_alpn: &'static [u8],
    relay: Option<(Arc<dyn RelayConnector>, RelayDialPurpose)>,
) -> io::Result<(String, client::TlsStream<BoxedAsyncStream>)> {
    let mut candidates = Vec::new();
    if port != 0 {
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
    }
    if candidates.is_empty() && relay.is_none() {
        return Err(io::Error::new(
            io::ErrorKind::NotConnected,
            "no host endpoints",
        ));
    }

    let has_direct_endpoints = !candidates.is_empty();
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
        let connector = connector.clone();
        set.spawn(async move {
            if let Some(delay) = stagger {
                tokio::time::sleep(delay).await;
            }
            let result = async {
                let socket = dial_tcp(&ep, port, timeout).await?;
                let boxed: BoxedAsyncStream = Box::new(socket);
                let stream = tokio::time::timeout(
                    HANDSHAKE_TIMEOUT,
                    connector.connect(
                        ServerName::try_from(SERVER_NAME).expect("valid server name"),
                        boxed,
                    ),
                )
                .await
                .map_err(|_| {
                    io::Error::new(io::ErrorKind::TimedOut, "TLS handshake timed out")
                })??;
                if stream.get_ref().1.alpn_protocol() != Some(expected_alpn) {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        "unexpected remote TLS ALPN protocol",
                    ));
                }
                Ok::<_, io::Error>(stream)
            }
            .await;
            result
                .map(|stream| (ep.clone(), stream))
                .map_err(|error| (ep, error))
        });
    }

    if let Some((relay_connector, purpose)) = relay {
        let delay = relay_connector.head_start_delay(has_direct_endpoints);
        let connector = connector.clone();
        set.spawn(async move {
            if !delay.is_zero() {
                tokio::time::sleep(delay).await;
            }
            let result = async {
                let raw_stream =
                    tokio::time::timeout(Duration::from_secs(12), relay_connector.dial(purpose))
                        .await
                        .map_err(|_| {
                            io::Error::new(io::ErrorKind::TimedOut, "relay dial timed out")
                        })??;
                let stream = tokio::time::timeout(
                    HANDSHAKE_TIMEOUT,
                    connector.connect(
                        ServerName::try_from(SERVER_NAME).expect("valid server name"),
                        raw_stream,
                    ),
                )
                .await
                .map_err(|_| {
                    io::Error::new(io::ErrorKind::TimedOut, "relay TLS handshake timed out")
                })??;
                if stream.get_ref().1.alpn_protocol() != Some(expected_alpn) {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        "unexpected remote TLS ALPN protocol",
                    ));
                }
                Ok::<_, io::Error>(stream)
            }
            .await;
            result
                .map(|stream| (RELAY_WINNER_LABEL.to_owned(), stream))
                .map_err(|error| (RELAY_WINNER_LABEL.to_owned(), error))
        });
    }

    let mut best_err: Option<(u8, String, io::Error)> = None;
    while let Some(joined) = set.join_next().await {
        match joined {
            Ok(Ok(value)) => {
                set.abort_all();
                return Ok(value);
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
        Some((_, ep, err)) if ep == RELAY_WINNER_LABEL => {
            Err(io::Error::new(err.kind(), format!("relay: {err}")))
        }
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

/// Dial a host's pairing ALPN with SPKI pinning (no client certificate yet).
pub async fn connect_pairing(
    endpoints: &[String],
    port: u16,
    expected_pin: [u8; 32],
) -> io::Result<client::TlsStream<BoxedAsyncStream>> {
    connect_pairing_with_relay(endpoints, port, expected_pin, None).await
}

/// Dial a host's pairing ALPN with SPKI pinning, racing direct endpoints and multiple relays.
pub async fn connect_pairing_with_relays(
    endpoints: &[String],
    port: u16,
    expected_pin: [u8; 32],
    relays: &[NamedRelayConnector],
) -> io::Result<client::TlsStream<BoxedAsyncStream>> {
    let connector = build_pairing_tls_connector(expected_pin)?;
    let has_direct = port != 0 && endpoints.iter().any(|ep| !ep.trim().is_empty());
    if relays.is_empty() {
        let (_winner, stream) =
            connect_tls_first(endpoints, port, None, connector, PAIRING_ALPN, None).await?;
        return Ok(stream);
    }
    if !has_direct {
        let (_winner, stream) = race_named_relays(
            relays,
            connector,
            PAIRING_ALPN,
            RelayDialPurpose::Pairing,
            Duration::ZERO,
        )
        .await?;
        return Ok(stream);
    }
    let direct_conn = connector.clone();
    let direct_eps = endpoints.to_vec();
    let relay_list = relays.to_vec();
    let relay_conn = connector.clone();
    let mut set = JoinSet::new();
    set.spawn(async move {
        connect_tls_first(&direct_eps, port, None, direct_conn, PAIRING_ALPN, None)
            .await
            .map(|(_, s)| s)
    });
    set.spawn(async move {
        race_named_relays(
            &relay_list,
            relay_conn,
            PAIRING_ALPN,
            RelayDialPurpose::Pairing,
            Duration::from_millis(300),
        )
        .await
        .map(|(_, s)| s)
    });
    let mut last_err = None;
    while let Some(joined) = set.join_next().await {
        match joined {
            Ok(Ok(stream)) => {
                set.abort_all();
                return Ok(stream);
            }
            Ok(Err(err)) => last_err = Some(err),
            Err(err) => last_err = Some(io::Error::other(err)),
        }
    }
    Err(last_err
        .unwrap_or_else(|| io::Error::new(io::ErrorKind::NotConnected, "no host endpoints")))
}

/// Dial a host's pairing ALPN with SPKI pinning, racing direct endpoints and an optional relay.
pub async fn connect_pairing_with_relay(
    endpoints: &[String],
    port: u16,
    expected_pin: [u8; 32],
    relay: Option<Arc<dyn RelayConnector>>,
) -> io::Result<client::TlsStream<BoxedAsyncStream>> {
    let connector = build_pairing_tls_connector(expected_pin)?;
    let (_winner, stream) = connect_tls_first(
        endpoints,
        port,
        None,
        connector,
        PAIRING_ALPN,
        relay.map(|r| (r, RelayDialPurpose::Pairing)),
    )
    .await?;
    Ok(stream)
}

/// Reusable paired mTLS client connector for business and PTY output lanes.
#[derive(Clone)]
pub struct PairedClient {
    endpoints: Vec<String>,
    port: u16,
    connector: TlsConnector,
    preferred_endpoint: Arc<Mutex<Option<(u64, String)>>>,
    relay: Option<Arc<dyn RelayConnector>>,
    relays: Vec<NamedRelayConnector>,
}

impl PairedClient {
    pub fn new(
        endpoints: Vec<String>,
        port: u16,
        expected_pin: [u8; 32],
        client_cert_der: Vec<u8>,
        client_key_der: Vec<u8>,
    ) -> io::Result<Self> {
        let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
        let verifier = Arc::new(PinnedServerVerifier {
            expected_pin,
            provider: provider.clone(),
        });
        let mut config = ClientConfig::builder_with_provider(provider)
            .with_protocol_versions(&[&rustls::version::TLS13])
            .map_err(io::Error::other)?
            .dangerous()
            .with_custom_certificate_verifier(verifier)
            .with_client_auth_cert(
                vec![CertificateDer::from(client_cert_der)],
                PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(client_key_der)),
            )
            .map_err(io::Error::other)?;
        config.alpn_protocols = vec![BUSINESS_ALPN.to_vec()];
        config.resumption = rustls::client::Resumption::disabled();
        Ok(Self {
            endpoints,
            port,
            connector: TlsConnector::from(Arc::new(config)),
            preferred_endpoint: Arc::new(Mutex::new(None)),
            relay: None,
            relays: Vec::new(),
        })
    }

    pub fn with_relay(mut self, relay: Arc<dyn RelayConnector>) -> Self {
        self.relay = Some(relay);
        self
    }

    pub fn with_relays(mut self, relays: Vec<NamedRelayConnector>) -> Self {
        self.relays = relays;
        self
    }

    fn bridge_stream(
        stream: client::TlsStream<BoxedAsyncStream>,
        write_timeout: Duration,
    ) -> Result<FrameLane, TransportError> {
        let (socket, relay) = loopback_tls::bridge(stream)?;
        let mut lane = socket.into_lane(write_timeout)?;
        lane.cancel = Box::new(PairedClientCancel {
            native: lane.cancel,
            relay: tokio::spawn(relay),
        });
        Ok(lane)
    }

    /// Connect strictly via direct TCP+TLS endpoints (no relay fallback).
    pub async fn connect_direct(
        &self,
        write_timeout: Duration,
    ) -> Result<(String, FrameLane), TransportError> {
        if self.port == 0 || self.endpoints.iter().all(|ep| ep.trim().is_empty()) {
            return Err(TransportError::Io(io::Error::new(
                io::ErrorKind::NotConnected,
                "no direct host endpoints",
            )));
        }
        let network_gen = NETWORK_GENERATION.load(Ordering::Acquire);
        let preferred = self.preferred_endpoint.lock().ok().and_then(|slot| {
            slot.as_ref()
                .filter(|(generation, _)| *generation == network_gen)
                .map(|(_, ep)| ep.clone())
        });
        let (winner, stream) = connect_tls_first(
            &self.endpoints,
            self.port,
            preferred.as_deref(),
            self.connector.clone(),
            BUSINESS_ALPN,
            None,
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
        Ok((winner, Self::bridge_stream(stream, write_timeout)?))
    }

    /// Connect strictly through one named relay connector.
    pub async fn connect_via_relay(
        &self,
        relay: &NamedRelayConnector,
        write_timeout: Duration,
    ) -> Result<FrameLane, TransportError> {
        let (_, stream) = race_named_relays(
            std::slice::from_ref(relay),
            self.connector.clone(),
            BUSINESS_ALPN,
            RelayDialPurpose::Business,
            Duration::ZERO,
        )
        .await
        .map_err(|e| {
            if e.kind() == io::ErrorKind::TimedOut {
                TransportError::Timeout
            } else {
                TransportError::Io(e)
            }
        })?;
        Self::bridge_stream(stream, write_timeout)
    }

    /// Race multiple named relay connectors with staggered head starts (`0ms`, `+250ms`, ...).
    pub async fn connect_relays_staggered(
        &self,
        relays: &[NamedRelayConnector],
        write_timeout: Duration,
    ) -> Result<(DialWinner, FrameLane), TransportError> {
        let (winner, stream) = race_named_relays(
            relays,
            self.connector.clone(),
            BUSINESS_ALPN,
            RelayDialPurpose::Business,
            Duration::ZERO,
        )
        .await
        .map_err(|e| {
            if e.kind() == io::ErrorKind::TimedOut {
                TransportError::Timeout
            } else {
                TransportError::Io(e)
            }
        })?;
        Ok((winner, Self::bridge_stream(stream, write_timeout)?))
    }

    /// Perform a full TLS 1.3 + SPKI Pin + mTLS identity probe against `endpoints:port`
    /// and close immediately on success (used for safe Wi-Fi return promotion).
    pub async fn probe_direct_identity(
        &self,
        endpoints: &[String],
        port: u16,
        timeout: Duration,
    ) -> io::Result<String> {
        let (winner, mut stream) = tokio::time::timeout(
            timeout,
            connect_tls_first(
                endpoints,
                port,
                None,
                self.connector.clone(),
                BUSINESS_ALPN,
                None,
            ),
        )
        .await
        .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "LAN promotion probe timed out"))??;
        let _ = stream.shutdown().await;
        Ok(winner)
    }

    pub async fn connect(&self, write_timeout: Duration) -> Result<FrameLane, TransportError> {
        if self.port == 0 && self.relay.is_none() && self.relays.is_empty() {
            return Err(TransportError::Io(io::Error::new(
                io::ErrorKind::InvalidData,
                "invalid remote TLS port",
            )));
        }
        let network_gen = NETWORK_GENERATION.load(Ordering::Acquire);
        let preferred = self.preferred_endpoint.lock().ok().and_then(|slot| {
            slot.as_ref()
                .filter(|(generation, _)| *generation == network_gen)
                .map(|(_, ep)| ep.clone())
        });
        let (winner, stream) = connect_tls_first(
            &self.endpoints,
            self.port,
            preferred.as_deref(),
            self.connector.clone(),
            BUSINESS_ALPN,
            self.relay.clone().map(|r| (r, RelayDialPurpose::Business)),
        )
        .await
        .map_err(|e| {
            if e.kind() == io::ErrorKind::TimedOut {
                TransportError::Timeout
            } else {
                TransportError::Io(e)
            }
        })?;
        // Never pin the relay as the sticky direct endpoint so LAN always wins when reachable.
        if winner != RELAY_WINNER_LABEL
            && let Ok(mut slot) = self.preferred_endpoint.lock()
        {
            *slot = Some((network_gen, winner));
        }
        let (socket, relay) = loopback_tls::bridge(stream)?;
        let mut lane = socket.into_lane(write_timeout)?;
        lane.cancel = Box::new(PairedClientCancel {
            native: lane.cancel,
            relay: tokio::spawn(relay),
        });
        Ok(lane)
    }
}

struct PairedClientCancel {
    native: Box<dyn Transport>,
    relay: JoinHandle<io::Result<()>>,
}

impl Transport for PairedClientCancel {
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

impl Drop for PairedClientCancel {
    fn drop(&mut self) {
        let _ = self.shutdown();
    }
}

#[cfg(test)]
mod tests {
    use std::{net::Ipv4Addr, sync::Mutex, time::Instant};

    use tokio::net::TcpListener;

    use super::*;

    #[test]
    fn sha256_matches_nist_vectors() {
        assert_eq!(
            hex_encode(&sha256(b"")),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
        assert_eq!(
            hex_encode(&sha256(b"abc")),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }

    #[test]
    fn identity_persists_across_reload_and_spki_pin_matches() {
        let dir = std::env::temp_dir().join(format!("morino-rtls-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let first = RemoteServerIdentity::load_or_generate(&dir).unwrap();
        let second = RemoteServerIdentity::load_or_generate(&dir).unwrap();
        assert_eq!(first.pin_bytes(), second.pin_bytes());
        assert_eq!(first.server_cert_der(), second.server_cert_der());
        assert_eq!(
            spki_sha256(first.server_cert_der()).unwrap(),
            first.pin_bytes()
        );
        assert_eq!(parse_pin_hex(&first.pin_hex()).unwrap(), first.pin_bytes());
        let _ = fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn pairing_alpn_and_business_mtls_enforce_pin_and_client_cert() {
        let dir = std::env::temp_dir().join(format!("morino-rtls-hs-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let server = RemoteServerIdentity::load_or_generate(&dir).unwrap();
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let endpoints = vec!["127.0.0.1".to_owned()];

        // 1. Pairing ALPN succeeds with correct pin.
        let accept_pair = async {
            let (sock, _) = listener.accept().await.unwrap();
            matches!(
                server.acceptor().accept(sock).await,
                Ok(AcceptedRemote::Pairing { .. })
            )
        };
        let (ok_pair, client_pair) = tokio::join!(
            accept_pair,
            connect_pairing(&endpoints, port, server.pin_bytes())
        );
        assert!(ok_pair);
        assert!(client_pair.is_ok());

        // 2. Pairing ALPN fails with wrong pin.
        let accept_bad_pin = async {
            let (sock, _) = listener.accept().await.unwrap();
            server.acceptor().accept(sock).await.is_ok()
        };
        let (_, client_bad_pin) = tokio::join!(
            accept_bad_pin,
            connect_pairing(&endpoints, port, [0x11; 32])
        );
        assert!(client_bad_pin.is_err());

        // 3. Business ALPN succeeds with issued client cert.
        let (key, csr) = ClientKeyPair::generate().unwrap();
        let (client_cert, fp) = server.issue_client_cert(&csr, "dev-1").unwrap();
        let paired = PairedClient::new(
            endpoints.clone(),
            port,
            server.pin_bytes(),
            client_cert,
            key.key_der(),
        )
        .unwrap();
        let accept_biz = async {
            let (sock, _) = listener.accept().await.unwrap();
            match server.acceptor().accept(sock).await {
                Ok(AcceptedRemote::Business {
                    client_fingerprint, ..
                }) => Some(client_fingerprint),
                _ => None,
            }
        };
        let (accepted_fp, client_biz) =
            tokio::join!(accept_biz, paired.connect(Duration::from_secs(2)));
        assert_eq!(accepted_fp.as_deref(), Some(fp.as_str()));
        assert!(client_biz.is_ok());

        let _ = fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn connect_first_races_past_unreachable_endpoint() {
        let empty = race_endpoints(&[], 47879, None, |_ep, _port, _timeout| async { Ok(()) })
            .await
            .unwrap_err();
        assert_eq!(empty.kind(), io::ErrorKind::NotConnected);

        let start = Instant::now();
        let endpoints = vec![
            "proxy-reject.invalid".to_owned(),
            "blackhole.invalid".to_owned(),
            "127.0.0.1".to_owned(),
        ];
        let (winner, ()) =
            race_endpoints(&endpoints, 47879, None, |ep, _port, _timeout| async move {
                match ep.as_str() {
                    "proxy-reject.invalid" => {
                        Err(io::Error::new(io::ErrorKind::InvalidData, "pin mismatch"))
                    }
                    "blackhole.invalid" => {
                        tokio::time::sleep(Duration::from_secs(5)).await;
                        Err(io::Error::new(io::ErrorKind::TimedOut, "blackhole"))
                    }
                    _ => Ok(()),
                }
            })
            .await
            .unwrap();
        let elapsed = start.elapsed();
        assert_eq!(winner, "127.0.0.1");
        assert!(
            elapsed < Duration::from_secs(2),
            "expected racing to bypass unreachable and rejected endpoints, took {elapsed:?}"
        );
    }

    #[tokio::test]
    async fn race_endpoints_prefers_connection_refused_over_eof_and_timeout() {
        let endpoints = vec![
            "192.168.31.160".to_owned(),
            "192.168.100.1".to_owned(),
            "10.20.46.229".to_owned(),
        ];
        let err =
            race_endpoints::<(), _, _>(&endpoints, 47879, None, |ep, _port, _timeout| async move {
                match ep.as_str() {
                    "192.168.31.160" => Err(io::Error::new(
                        io::ErrorKind::ConnectionRefused,
                        "connection refused",
                    )),
                    "192.168.100.1" => {
                        tokio::time::sleep(Duration::from_millis(20)).await;
                        Err(io::Error::new(
                            io::ErrorKind::UnexpectedEof,
                            "tls handshake eof",
                        ))
                    }
                    _ => {
                        tokio::time::sleep(Duration::from_millis(40)).await;
                        Err(io::Error::new(io::ErrorKind::TimedOut, "timed out"))
                    }
                }
            })
            .await
            .unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::ConnectionRefused);
        assert!(err.to_string().contains("192.168.31.160:47879"));
    }

    #[tokio::test]
    async fn sticky_preferred_endpoint_gets_head_start_and_falls_back_on_failure() {
        let endpoints = vec!["192.168.31.10".to_owned(), "192.168.31.20".to_owned()];
        let (winner, ()) = race_endpoints(
            &endpoints,
            47879,
            Some("192.168.31.20"),
            |ep, _port, _timeout| async move {
                if ep == "192.168.31.10" {
                    tokio::time::sleep(Duration::from_millis(5)).await;
                }
                Ok(())
            },
        )
        .await
        .unwrap();
        assert_eq!(winner, "192.168.31.20");

        let (fallback, ()) = race_endpoints(
            &endpoints,
            47879,
            Some("192.168.31.20"),
            |ep, _port, _timeout| async move {
                if ep == "192.168.31.20" {
                    return Err(io::Error::new(
                        io::ErrorKind::ConnectionRefused,
                        "preferred down",
                    ));
                }
                Ok(())
            },
        )
        .await
        .unwrap();
        assert_eq!(fallback, "192.168.31.10");
    }

    #[test]
    fn notify_network_changed_invalidates_stale_sticky_endpoint() {
        let initial = NETWORK_GENERATION.load(Ordering::Acquire);
        let slot = Mutex::new(Some((initial, "192.168.1.10".to_owned())));
        let current = |network_gen: u64| {
            slot.lock().ok().and_then(|s| {
                s.as_ref()
                    .filter(|(g, _)| *g == network_gen)
                    .map(|(_, ep)| ep.clone())
            })
        };
        assert_eq!(current(initial).as_deref(), Some("192.168.1.10"));
        let next = notify_network_changed();
        assert!(next > initial);
        assert_eq!(current(next), None);
    }

    struct DuplexRelay {
        tx: tokio::sync::mpsc::Sender<(RelayDialPurpose, BoxedAsyncStream)>,
        delay: Duration,
    }

    impl RelayConnector for DuplexRelay {
        fn dial(
            &self,
            purpose: RelayDialPurpose,
        ) -> Pin<Box<dyn Future<Output = io::Result<BoxedAsyncStream>> + Send + '_>> {
            let tx = self.tx.clone();
            Box::pin(async move {
                let (client_end, server_end) = tokio::io::duplex(64 * 1024);
                tx.send((purpose, Box::new(server_end)))
                    .await
                    .map_err(|_| io::Error::new(io::ErrorKind::ConnectionReset, "relay closed"))?;
                Ok(Box::new(client_end) as BoxedAsyncStream)
            })
        }

        fn head_start_delay(&self, has_direct_endpoints: bool) -> Duration {
            if has_direct_endpoints {
                self.delay
            } else {
                Duration::ZERO
            }
        }
    }

    #[tokio::test]
    async fn relay_connector_carries_pairing_and_mtls_and_respects_direct_priority() {
        let dir = std::env::temp_dir().join(format!("morino-rtls-relay-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let server = RemoteServerIdentity::load_or_generate(&dir).unwrap();
        let (tx, mut rx) = tokio::sync::mpsc::channel(4);
        let relay: Arc<dyn RelayConnector> = Arc::new(DuplexRelay {
            tx,
            delay: Duration::from_millis(20),
        });

        // Pairing over relay with zero direct endpoints.
        let acceptor = server.acceptor();
        let accept_pair = async move {
            let (purpose, stream) = rx.recv().await.unwrap();
            assert_eq!(purpose, RelayDialPurpose::Pairing);
            let accepted = acceptor.accept_stream(stream).await.unwrap();
            (matches!(accepted, AcceptedRemote::Pairing { .. }), rx)
        };
        let ((pair_ok, mut rx), pair_client) = tokio::join!(
            accept_pair,
            connect_pairing_with_relay(&[], 0, server.pin_bytes(), Some(relay.clone()))
        );
        assert!(pair_ok);
        assert!(pair_client.is_ok());
        drop(pair_client);

        // Business mTLS over relay falls back when direct port is closed.
        let (key, csr) = ClientKeyPair::generate().unwrap();
        let (client_cert, fp) = server.issue_client_cert(&csr, "dev-relay").unwrap();
        let closed_listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
        let closed_port = closed_listener.local_addr().unwrap().port();
        drop(closed_listener);

        let paired = PairedClient::new(
            vec!["127.0.0.1".to_owned()],
            closed_port,
            server.pin_bytes(),
            client_cert.clone(),
            key.key_der(),
        )
        .unwrap()
        .with_relay(relay.clone());
        let acceptor = server.acceptor();
        let accept_biz = async move {
            let (purpose, stream) = rx.recv().await.unwrap();
            assert_eq!(purpose, RelayDialPurpose::Business);
            match acceptor.accept_stream(stream).await.unwrap() {
                AcceptedRemote::Business {
                    client_fingerprint, ..
                } => Some(client_fingerprint),
                _ => None,
            }
        };
        let (accepted_fp, client_biz) =
            tokio::join!(accept_biz, paired.connect(Duration::from_secs(2)));
        assert_eq!(accepted_fp.as_deref(), Some(fp.as_str()));
        assert!(client_biz.is_ok());
        drop(client_biz);

        // With a live direct TCP listener and a delayed relay, direct wins and relay is skipped.
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
        let live_port = listener.local_addr().unwrap().port();
        let (tx2, mut rx2) = tokio::sync::mpsc::channel(2);
        let slow_relay: Arc<dyn RelayConnector> = Arc::new(DuplexRelay {
            tx: tx2,
            delay: Duration::from_secs(2),
        });
        let paired_direct = PairedClient::new(
            vec!["127.0.0.1".to_owned()],
            live_port,
            server.pin_bytes(),
            client_cert,
            key.key_der(),
        )
        .unwrap()
        .with_relay(slow_relay);
        let acceptor = server.acceptor();
        let accept_direct = async move {
            let (sock, _) = listener.accept().await.unwrap();
            matches!(
                acceptor.accept(sock).await,
                Ok(AcceptedRemote::Business { .. })
            )
        };
        let (direct_ok, client_direct) =
            tokio::join!(accept_direct, paired_direct.connect(Duration::from_secs(2)));
        assert!(direct_ok);
        assert!(client_direct.is_ok());
        assert!(rx2.try_recv().is_err());

        let _ = fs::remove_dir_all(&dir);
    }
}
