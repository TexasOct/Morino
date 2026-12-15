//! Server identity, SPKI pinning and client certificate issuance.
use std::{fmt::Write as _, sync::Arc, time::Duration};

use octarium_protocol::ALPN;
use rcgen::{
    BasicConstraints, CertificateParams, CertificateSigningRequestParams, DnType,
    ExtendedKeyUsagePurpose, IsCa, KeyPair, KeyUsagePurpose, PKCS_ECDSA_P256_SHA256,
};
use rustls::{
    ClientConfig, RootCertStore, ServerConfig,
    client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier},
    crypto::CryptoProvider,
    pki_types::{
        CertificateDer, CertificateSigningRequestDer, PrivateKeyDer, PrivatePkcs8KeyDer,
        ServerName, UnixTime,
    },
    server::WebPkiClientVerifier,
};
use sha2::{Digest, Sha256};
use x509_parser::prelude::parse_x509_certificate;

use crate::error::QuicError;

/// A server certificate and key plus the pin clients must match.
pub struct ServerIdentity {
    /// Leaf certificate first, then any chain material.
    pub cert_chain: Vec<CertificateDer<'static>>,
    /// PKCS#8 private key.
    pub key: PrivateKeyDer<'static>,
    /// SHA-256 of the leaf SubjectPublicKeyInfo.
    pub spki: [u8; 32],
}

impl ServerIdentity {
    /// Generate a self-signed P-256 server identity with SAN `octarium`.
    pub fn generate(common_name: &str) -> Result<Self, QuicError> {
        let key = KeyPair::generate_for(&PKCS_ECDSA_P256_SHA256)
            .map_err(|error| QuicError::Identity(error.to_string()))?;
        let mut params = CertificateParams::new(vec!["octarium".to_owned()])
            .map_err(|error| QuicError::Identity(error.to_string()))?;
        params
            .distinguished_name
            .push(DnType::CommonName, common_name);
        params.is_ca = IsCa::NoCa;
        params.key_usages = vec![KeyUsagePurpose::DigitalSignature];
        params.extended_key_usages = vec![ExtendedKeyUsagePurpose::ServerAuth];
        let certificate = params
            .self_signed(&key)
            .map_err(|error| QuicError::Identity(error.to_string()))?;
        let cert_der = certificate.der().clone();
        let spki = spki_fingerprint(&cert_der)?;
        Ok(Self {
            cert_chain: vec![cert_der],
            key: PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(key.serialize_der())),
            spki,
        })
    }

    /// Printable `sha256:...` pin.
    pub fn pin_hex(&self) -> String {
        pin_hex(&self.spki)
    }
}

/// A self-signed client CA that signs enrolled clients.
pub struct ClientAuthority {
    params: CertificateParams,
    key: KeyPair,
    cert: CertificateDer<'static>,
}

impl ClientAuthority {
    /// Generate a P-256 client CA.
    pub fn generate(common_name: &str) -> Result<Self, QuicError> {
        let key = KeyPair::generate_for(&PKCS_ECDSA_P256_SHA256)
            .map_err(|error| QuicError::Identity(error.to_string()))?;
        let mut params = CertificateParams::new(Vec::new())
            .map_err(|error| QuicError::Identity(error.to_string()))?;
        params
            .distinguished_name
            .push(DnType::CommonName, common_name);
        params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
        params.key_usages = vec![
            KeyUsagePurpose::KeyCertSign,
            KeyUsagePurpose::CrlSign,
            KeyUsagePurpose::DigitalSignature,
        ];
        let certificate = params
            .self_signed(&key)
            .map_err(|error| QuicError::Identity(error.to_string()))?;
        Ok(Self {
            params,
            key,
            cert: certificate.der().clone(),
        })
    }

    /// CA certificate clients must trust for their own chain.
    pub fn certificate(&self) -> CertificateDer<'static> {
        self.cert.clone()
    }

    /// Sign a client CSR and return the chain the client presents.
    pub fn issue(&self, csr_der: &[u8]) -> Result<Vec<CertificateDer<'static>>, QuicError> {
        let csr = CertificateSigningRequestParams::from_der(&CertificateSigningRequestDer::from(
            csr_der.to_vec(),
        ))
        .map_err(|error| QuicError::Certificate(error.to_string()))?;
        if !matches!(csr.params.is_ca, IsCa::NoCa) {
            return Err(QuicError::Certificate(
                "a client CSR may not request CA basic constraints".to_owned(),
            ));
        }
        if !csr
            .params
            .extended_key_usages
            .contains(&ExtendedKeyUsagePurpose::ClientAuth)
        {
            return Err(QuicError::Certificate(
                "a client CSR must request the clientAuth extended key usage".to_owned(),
            ));
        }
        let issuer = rcgen::Issuer::from_params(&self.params, &self.key);
        let certificate = csr
            .signed_by(&issuer)
            .map_err(|error| QuicError::Certificate(error.to_string()))?;
        Ok(vec![certificate.der().clone(), self.cert.clone()])
    }
}

/// A client keypair and the CSR the server signs.
pub struct ClientKey {
    key: KeyPair,
    csr: CertificateSigningRequestDer<'static>,
}

impl ClientKey {
    /// Generate a P-256 keypair and a client-auth CSR.
    pub fn generate(common_name: &str) -> Result<Self, QuicError> {
        let key = KeyPair::generate_for(&PKCS_ECDSA_P256_SHA256)
            .map_err(|error| QuicError::Identity(error.to_string()))?;
        let mut params = CertificateParams::new(Vec::new())
            .map_err(|error| QuicError::Identity(error.to_string()))?;
        params
            .distinguished_name
            .push(DnType::CommonName, common_name);
        params.extended_key_usages = vec![ExtendedKeyUsagePurpose::ClientAuth];
        let csr = params
            .serialize_request(&key)
            .map_err(|error| QuicError::Identity(error.to_string()))?;
        Ok(Self {
            key,
            csr: csr.der().clone(),
        })
    }

    /// DER-encoded CSR to send over the enrollment channel.
    pub fn csr_der(&self) -> &CertificateSigningRequestDer<'static> {
        &self.csr
    }

    /// Combine the issued chain with the held private key.
    pub fn finish(self, cert_chain: Vec<CertificateDer<'static>>) -> ClientIdentity {
        ClientIdentity {
            cert_chain,
            key: PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(self.key.serialize_der())),
        }
    }
}

/// A client certificate chain and key.
pub struct ClientIdentity {
    /// Leaf certificate first, then the CA chain.
    pub cert_chain: Vec<CertificateDer<'static>>,
    /// PKCS#8 private key.
    pub key: PrivateKeyDer<'static>,
}

/// The current rustls crypto provider.
pub fn provider() -> Arc<CryptoProvider> {
    Arc::new(rustls::crypto::ring::default_provider())
}

/// SHA-256 of a certificate's SubjectPublicKeyInfo.
pub fn spki_fingerprint(cert: &CertificateDer<'_>) -> Result<[u8; 32], QuicError> {
    let (_, parsed) = parse_x509_certificate(cert.as_ref())
        .map_err(|error| QuicError::Certificate(error.to_string()))?;
    let mut digest = Sha256::new();
    digest.update(parsed.subject_pki.raw);
    Ok(digest.finalize().into())
}

/// Format a pin as lowercase hex with a `sha256:` prefix.
pub fn pin_hex(pin: &[u8; 32]) -> String {
    let mut text = String::with_capacity(7 + 64);
    text.push_str("sha256:");
    for byte in pin {
        write!(text, "{byte:02x}").expect("writing to a String cannot fail");
    }
    text
}

/// Verify a server certificate against an SPKI pin.
#[derive(Debug)]
pub struct PinnedServerVerifier {
    pin: [u8; 32],
    provider: Arc<CryptoProvider>,
}

impl PinnedServerVerifier {
    /// Build a verifier that accepts only `pin`.
    pub fn new(pin: [u8; 32], provider: Arc<CryptoProvider>) -> Self {
        Self { pin, provider }
    }
}

impl ServerCertVerifier for PinnedServerVerifier {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _server_name: &ServerName<'_>,
        _ocsp_response: &[u8],
        now: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        let actual = spki_fingerprint(end_entity)
            .map_err(|error| rustls::Error::General(error.to_string()))?;
        if actual != self.pin {
            return Err(rustls::Error::General(format!(
                "server SPKI {} does not match the pinned {}",
                pin_hex(&actual),
                pin_hex(&self.pin)
            )));
        }

        let (_, certificate) = parse_x509_certificate(end_entity.as_ref())
            .map_err(|error| rustls::Error::General(error.to_string()))?;
        let validity = certificate.validity();
        let now = now.as_secs() as i64;
        if now < validity.not_before.timestamp() || now > validity.not_after.timestamp() {
            return Err(rustls::Error::General(
                "server certificate is outside its validity window".to_owned(),
            ));
        }

        Ok(ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &rustls::DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls12_signature(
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
        dss: &rustls::DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls13_signature(
            message,
            cert,
            dss,
            &self.provider.signature_verification_algorithms,
        )
    }

    fn supported_verify_schemes(&self) -> Vec<rustls::SignatureScheme> {
        self.provider
            .signature_verification_algorithms
            .supported_schemes()
    }
}

/// Build the QUIC server configuration with optional client authentication.
pub fn server_config(
    identity: &ServerIdentity,
    client_ca: &CertificateDer<'static>,
) -> Result<quinn::ServerConfig, QuicError> {
    let provider = provider();
    let mut roots = RootCertStore::empty();
    roots
        .add(client_ca.clone())
        .map_err(|error| QuicError::Certificate(error.to_string()))?;
    let verifier = WebPkiClientVerifier::builder_with_provider(Arc::new(roots), provider.clone())
        .allow_unauthenticated()
        .build()
        .map_err(|error| QuicError::Certificate(error.to_string()))?;

    let mut crypto = ServerConfig::builder_with_provider(provider)
        .with_protocol_versions(&[&rustls::version::TLS13])
        .map_err(|error| QuicError::Configuration(error.to_string()))?
        .with_client_cert_verifier(verifier)
        .with_single_cert(identity.cert_chain.clone(), identity.key.clone_key())
        .map_err(|error| QuicError::Certificate(error.to_string()))?;
    crypto.alpn_protocols = vec![ALPN.to_vec()];

    let crypto = quinn::crypto::rustls::QuicServerConfig::try_from(crypto)
        .map_err(|error| QuicError::Configuration(error.to_string()))?;
    let mut config = quinn::ServerConfig::with_crypto(Arc::new(crypto));
    config.migration(false);
    config.transport_config(Arc::new(transport_config()));
    Ok(config)
}

/// Build the QUIC client configuration with a pinned server identity.
pub fn client_config(
    pin: [u8; 32],
    identity: Option<&ClientIdentity>,
) -> Result<quinn::ClientConfig, QuicError> {
    let provider = provider();
    let builder = ClientConfig::builder_with_provider(provider.clone())
        .with_protocol_versions(&[&rustls::version::TLS13])
        .map_err(|error| QuicError::Configuration(error.to_string()))?
        .dangerous()
        .with_custom_certificate_verifier(Arc::new(PinnedServerVerifier::new(
            pin,
            provider.clone(),
        )));
    let mut crypto = match identity {
        Some(identity) => builder
            .with_client_auth_cert(identity.cert_chain.clone(), identity.key.clone_key())
            .map_err(|error| QuicError::Certificate(error.to_string()))?,
        None => builder.with_no_client_auth(),
    };
    crypto.alpn_protocols = vec![ALPN.to_vec()];

    let crypto = quinn::crypto::rustls::QuicClientConfig::try_from(crypto)
        .map_err(|error| QuicError::Configuration(error.to_string()))?;
    let mut config = quinn::ClientConfig::new(Arc::new(crypto));
    config.transport_config(Arc::new(transport_config()));
    Ok(config)
}

fn transport_config() -> quinn::TransportConfig {
    let mut transport = quinn::TransportConfig::default();
    transport.max_concurrent_bidi_streams(8u32.into());
    transport.max_concurrent_uni_streams(0u32.into());
    transport.max_idle_timeout(Some(
        Duration::from_secs(60)
            .try_into()
            .expect("a 60 second idle timeout is valid"),
    ));
    transport.keep_alive_interval(Some(Duration::from_secs(20)));
    transport.stream_receive_window((20 * 1024 * 1024u32).into());
    transport.receive_window((128 * 1024 * 1024u32).into());
    transport.send_window(128 * 1024 * 1024);
    transport
}

#[cfg(test)]
mod tests {
    use rustls::{
        client::danger::ServerCertVerifier,
        pki_types::{ServerName, UnixTime},
    };

    use super::{
        ClientAuthority, PinnedServerVerifier, ServerIdentity, provider, spki_fingerprint,
    };

    #[test]
    fn spki_pin_is_stable_and_distinguishes_server_keys() {
        let first = ServerIdentity::generate("first").expect("first identity");
        let second = ServerIdentity::generate("second").expect("second identity");
        assert_eq!(
            first.spki,
            spki_fingerprint(&first.cert_chain[0]).expect("pin")
        );
        assert_ne!(first.spki, second.spki);
        assert!(first.pin_hex().starts_with("sha256:"));
        assert_eq!(first.pin_hex().len(), "sha256:".len() + 64);
    }

    #[test]
    fn pinned_verifier_accepts_only_the_enrolled_spki() {
        let first = ServerIdentity::generate("first").expect("first identity");
        let second = ServerIdentity::generate("second").expect("second identity");
        let verifier = PinnedServerVerifier::new(first.spki, provider());
        let name = ServerName::try_from("octarium").expect("server name");

        assert!(
            verifier
                .verify_server_cert(&first.cert_chain[0], &[], &name, &[], UnixTime::now(),)
                .is_ok()
        );
        assert!(
            verifier
                .verify_server_cert(&second.cert_chain[0], &[], &name, &[], UnixTime::now(),)
                .is_err()
        );
    }

    #[test]
    fn client_csr_requires_client_auth_eku() {
        let authority = ClientAuthority::generate("client-ca").expect("client CA");
        let key = rcgen::KeyPair::generate_for(&rcgen::PKCS_ECDSA_P256_SHA256).expect("client key");
        let params = rcgen::CertificateParams::new(Vec::new()).expect("client params");
        let csr = params.serialize_request(&key).expect("client CSR");

        assert!(
            authority.issue(csr.der().as_ref()).is_err(),
            "a CSR without clientAuth must not be signed"
        );
    }
}
