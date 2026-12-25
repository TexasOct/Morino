//! QUIC endpoints and connections used by the protocol handshake.
use std::{net::SocketAddr, sync::Arc, time::Duration};

use quinn::{Connection, Endpoint};
use rustls::pki_types::CertificateDer;
use tokio::runtime::{Builder, Runtime};

use crate::{
    error::QuicError,
    identity::{self, ClientIdentity, ServerIdentity},
    stream::QuicStream,
};

/// How long a client waits for the QUIC handshake.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
/// How long a server waits for a connection or its control stream.
const ACCEPT_TIMEOUT: Duration = Duration::from_secs(30);

/// A bound QUIC server endpoint.
pub struct QuicServer {
    endpoint: Endpoint,
    runtime: Arc<Runtime>,
}

impl QuicServer {
    /// Bind a server with the given identity and client CA.
    pub fn bind(
        address: SocketAddr,
        identity: &ServerIdentity,
        client_ca: &CertificateDer<'static>,
    ) -> Result<Self, QuicError> {
        let runtime = runtime()?;
        let config = identity::server_config(identity, client_ca)?;
        let endpoint = {
            let _guard = runtime.enter();
            Endpoint::server(config, address)
                .map_err(|error| QuicError::Endpoint(error.to_string()))?
        };
        Ok(Self {
            endpoint,
            runtime: Arc::new(runtime),
        })
    }

    /// The bound UDP address, useful when the caller requested port zero.
    pub fn local_addr(&self) -> Result<SocketAddr, QuicError> {
        self.endpoint
            .local_addr()
            .map_err(|error| QuicError::Endpoint(error.to_string()))
    }

    /// Accept one connection and return its control handle.
    pub fn accept(&self) -> Result<QuicConnection, QuicError> {
        let incoming = self
            .runtime
            .block_on(async { tokio::time::timeout(ACCEPT_TIMEOUT, self.endpoint.accept()).await })
            .map_err(|_| QuicError::Timeout)?
            .ok_or(QuicError::Closed)?;
        let connection = self
            .runtime
            .block_on(async { tokio::time::timeout(ACCEPT_TIMEOUT, incoming).await })
            .map_err(|_| QuicError::Timeout)?
            .map_err(|error| QuicError::Connection(error.to_string()))?;
        Ok(QuicConnection::new(connection, self.runtime.clone()))
    }
}

/// A connected QUIC peer.
#[derive(Clone)]
pub struct QuicConnection {
    connection: Connection,
    runtime: Arc<Runtime>,
}

impl QuicConnection {
    fn new(connection: Connection, runtime: Arc<Runtime>) -> Self {
        Self {
            connection,
            runtime,
        }
    }

    /// Certificates the peer presented, if it presented any.
    pub fn peer_identity(&self) -> Option<Vec<CertificateDer<'static>>> {
        self.connection
            .peer_identity()
            .and_then(|identity| identity.downcast::<Vec<CertificateDer<'static>>>().ok())
            .map(|certificates| *certificates)
    }

    /// Open a bidirectional stream and wrap it as a framed lane.
    pub fn open_bi(&self) -> Result<QuicStream, QuicError> {
        let (send, receive) = self
            .runtime
            .block_on(async { self.connection.open_bi().await })
            .map_err(|error| QuicError::Stream(error.to_string()))?;
        Ok(QuicStream::new(send, receive, self.runtime.clone()))
    }

    /// Accept a bidirectional stream and wrap it as a framed lane.
    pub fn accept_bi(&self) -> Result<QuicStream, QuicError> {
        let (send, receive) = self
            .runtime
            .block_on(async {
                tokio::time::timeout(ACCEPT_TIMEOUT, self.connection.accept_bi()).await
            })
            .map_err(|_| QuicError::Timeout)?
            .map_err(|error| QuicError::Stream(error.to_string()))?;
        Ok(QuicStream::new(send, receive, self.runtime.clone()))
    }

    /// TLS exporter material, used by enrollment proofs.
    pub fn export_keying_material(
        &self,
        output: &mut [u8],
        label: &[u8],
        context: &[u8],
    ) -> Result<(), QuicError> {
        self.connection
            .export_keying_material(output, label, context)
            .map_err(|error| QuicError::Connection(format!("{error:?}")))
    }

    /// Stable identifier for diagnostics; never a business identity.
    pub fn stable_id(&self) -> usize {
        self.connection.stable_id()
    }

    /// Close the connection with an application code.
    pub fn close(&self, code: u32, reason: &[u8]) {
        self.connection.close(code.into(), reason);
    }
}

/// A connected QUIC client and its endpoint.
pub struct QuicClient {
    endpoint: Endpoint,
    connection: QuicConnection,
    runtime: Arc<Runtime>,
}

impl QuicClient {
    /// Connect to `address`, accepting exactly the server SPKI `pin`.
    pub fn connect(
        address: SocketAddr,
        pin: [u8; 32],
        identity: Option<&ClientIdentity>,
    ) -> Result<Self, QuicError> {
        let runtime = runtime()?;
        let config = identity::client_config(pin, identity)?;
        let mut endpoint = {
            let _guard = runtime.enter();
            Endpoint::client("0.0.0.0:0".parse().expect("a valid bind address"))
                .map_err(|error| QuicError::Endpoint(error.to_string()))?
        };
        endpoint.set_default_client_config(config);
        let connecting = {
            let _guard = runtime.enter();
            endpoint
                .connect(address, "morino")
                .map_err(|error| QuicError::Endpoint(error.to_string()))?
        };
        let connection = runtime
            .block_on(async { tokio::time::timeout(CONNECT_TIMEOUT, connecting).await })
            .map_err(|_| QuicError::Timeout)?
            .map_err(|error| QuicError::Connection(error.to_string()))?;
        let runtime = Arc::new(runtime);
        let connection = QuicConnection::new(connection, runtime.clone());
        Ok(Self {
            endpoint,
            connection,
            runtime,
        })
    }

    /// The live connection.
    pub fn connection(&self) -> &QuicConnection {
        &self.connection
    }

    /// Open a bidirectional stream and wrap it as a framed lane.
    pub fn open_bi(&self) -> Result<QuicStream, QuicError> {
        self.connection.open_bi()
    }

    /// Close the client endpoint after the connection is no longer needed.
    pub fn close(self) {
        self.endpoint.close(0u32.into(), b"client shutdown");
    }

    /// Keep the endpoint handle alive for the client's lifetime.
    pub fn endpoint(&self) -> &Endpoint {
        &self.endpoint
    }

    /// Runtime handle used by the connection and its lanes.
    pub fn runtime(&self) -> &Arc<Runtime> {
        &self.runtime
    }
}

fn runtime() -> Result<Runtime, QuicError> {
    Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .map_err(|error| QuicError::Configuration(error.to_string()))
}
