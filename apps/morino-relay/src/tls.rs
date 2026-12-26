//! Built-in TLS 1.3 acceptor loading PEM certificate chains and private keys.
use std::{path::Path, sync::Arc};

use anyhow::{Context, Result, bail};
use rustls::{
    ServerConfig,
    pki_types::{CertificateDer, PrivateKeyDer, pem::PemObject},
};
use tokio_rustls::TlsAcceptor;

/// Load a TLS acceptor forcing HTTP/1.1 ALPN so WebSocket upgrades never negotiate H2.
pub(crate) fn load_tls_acceptor(cert_path: &Path, key_path: &Path) -> Result<TlsAcceptor> {
    let certs: Vec<CertificateDer<'static>> = CertificateDer::pem_file_iter(cert_path)
        .with_context(|| {
            format!(
                "failed to open TLS certificate file {}",
                cert_path.display()
            )
        })?
        .collect::<std::result::Result<Vec<_>, _>>()
        .with_context(|| format!("invalid PEM certificate in {}", cert_path.display()))?;
    if certs.is_empty() {
        bail!(
            "TLS certificate file {} contains no certificates",
            cert_path.display()
        );
    }
    let key = PrivateKeyDer::from_pem_file(key_path)
        .with_context(|| format!("failed to load TLS private key from {}", key_path.display()))?;

    let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    let mut config = ServerConfig::builder_with_provider(provider)
        .with_protocol_versions(&[&rustls::version::TLS13])
        .context("failed to configure TLS 1.3")?
        .with_no_client_auth()
        .with_single_cert(certs, key)
        .context("TLS certificate and private key do not match")?;
    config.alpn_protocols = vec![b"http/1.1".to_vec()];
    Ok(TlsAcceptor::from(Arc::new(config)))
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::load_tls_acceptor;

    #[test]
    fn loads_valid_pem_pair_and_rejects_invalid_files() {
        let dir = tempfile::tempdir().unwrap();
        let certified = rcgen::generate_simple_self_signed(vec!["localhost".into()]).unwrap();
        let cert_path = dir.path().join("fullchain.pem");
        let key_path = dir.path().join("privkey.pem");
        fs::write(&cert_path, certified.cert.pem()).unwrap();
        fs::write(&key_path, certified.signing_key.serialize_pem()).unwrap();

        let _acceptor = load_tls_acceptor(&cert_path, &key_path).expect("valid pem pair");

        let bad_cert = dir.path().join("bad.pem");
        fs::write(&bad_cert, "not a pem").unwrap();
        assert!(load_tls_acceptor(&bad_cert, &key_path).is_err());
        assert!(load_tls_acceptor(&dir.path().join("missing.pem"), &key_path).is_err());
    }
}
