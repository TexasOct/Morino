//! Daemon dialing, transport handshake (`Hello/Ready`), and bootstrap verification.
//!
//! Uses `octarium-ui-ipc` (`ConnectedLane`) via `RemoteClient` to negotiate the
//! session and validate `WireBootstrap`. Failed handshakes or incompatible
//! bootstraps shut down the detached reader/socket cleanly without publishing a
//! connection. Connection establishment here does not read the workspace
//! registry; the workspace directory layer fetches and accepts it on the
//! returned connection.
#[cfg(not(any(target_os = "ios", target_os = "android")))]
use std::path::Path;
use std::{path::PathBuf, sync::Arc, time::Duration};

use crate::management::LocalProfile;
#[cfg(not(any(target_os = "ios", target_os = "android")))]
use crate::management::{Connector, DaemonManager, FailureKind, ManagementError};
use base64::{Engine as _, engine::general_purpose::STANDARD as B64};
use octarium_api::ServiceId;
use octarium_protocol::{ClientIdentity, OutputGrant, OutputMessage};
#[cfg(not(any(target_os = "ios", target_os = "android")))]
use octarium_transport::TransportError;
use octarium_transport::{
    OutputConnector, OutputLane, TcpOutputConnector, Transport, connect_tcp,
    remote_tls::{PairedClient, parse_pin_hex},
};

use super::{credentials::CredentialStore, target::DaemonTarget};
#[cfg(not(any(target_os = "ios", target_os = "android")))]
use crate::ipc::connect_local;
#[cfg(any(target_os = "ios", target_os = "android"))]
use crate::ipc::connect_local_at;
use crate::ipc::{
    BusinessConnection, BusinessConnector, ClientControl, RemoteClient, RemoteError, hello,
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
        return Err(RemoteError::Operation(octarium_api::BackendError::new(
            octarium_api::ErrorCode::WrongBackend,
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

struct PairedTlsLane(PairedClient);

impl PairedTlsLane {
    fn dial(&self) -> Result<OutputLane, octarium_transport::TransportError> {
        use tokio::runtime::{Handle, RuntimeFlavor};

        let client = self.0.clone();
        let (sender, receiver) = std::sync::mpsc::sync_channel(1);
        octarium_ui_core::ipc::async_runtime::io_runtime().spawn(async move {
            let _ = sender.send(client.connect(Duration::from_secs(4)).await);
        });
        let wait = || {
            receiver
                .recv()
                .map_err(|_| octarium_transport::TransportError::Closed)
        };
        if Handle::try_current()
            .is_ok_and(|handle| handle.runtime_flavor() == RuntimeFlavor::MultiThread)
        {
            tokio::task::block_in_place(wait)?
        } else {
            wait()?
        }
    }
}

impl OutputConnector for PairedTlsLane {
    fn connect(
        &self,
        grant: OutputGrant,
    ) -> Result<OutputLane, octarium_transport::TransportError> {
        let frame = OutputMessage::Bind {
            grant,
            credential: Vec::new(),
        }
        .encode()
        .map_err(|_| octarium_transport::TransportError::Closed)?;
        let mut lane = self.dial()?;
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
    client_directory: PathBuf,
    identity: ClientIdentity,
}

impl BusinessConnector for PairedTlsConnector {
    fn connect(&self) -> Result<BusinessConnection, RemoteError> {
        let creds = CredentialStore::new(&self.client_directory)
            .load(&self.device_id)
            .map_err(|error| {
                RemoteError::Unauthorized(format!("paired device credentials unavailable: {error}"))
            })?;
        let pin = parse_pin_hex(&self.server_pin).map_err(|error| {
            RemoteError::Unauthorized(format!("invalid pinned server identity: {error}"))
        })?;
        let client_cert = B64.decode(creds.client_cert_der_b64.trim()).map_err(|_| {
            RemoteError::Unauthorized("invalid paired client certificate encoding".into())
        })?;
        let client_key = B64
            .decode(creds.client_key_der_b64.trim())
            .map_err(|_| RemoteError::Unauthorized("invalid paired client key encoding".into()))?;
        let paired = PairedClient::new(
            self.endpoints.clone(),
            self.port,
            pin,
            client_cert,
            client_key,
        )
        .map_err(|error| RemoteError::Transport(octarium_transport::TransportError::Io(error)))?;
        let lane = Arc::new(PairedTlsLane(paired));
        let (client, bootstrap) = RemoteClient::connect_lane(
            lane.dial().map_err(RemoteError::Transport)?,
            &hello(&self.identity.name, &self.identity.version),
            Some(lane),
        )?;
        if let Some(expected) = self.expected_backend.as_deref()
            && client.server().backend_id != expected
        {
            return Err(RemoteError::Operation(octarium_api::BackendError::new(
                octarium_api::ErrorCode::WrongBackend,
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
    socket: std::path::PathBuf,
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
                    RemoteError::Operation(e) if e.code == octarium_api::ErrorCode::Unsupported => {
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
            client_directory,
        } => ClientControl::connect_with_connector(Arc::new(PairedTlsConnector {
            endpoints: endpoints.clone(),
            port: *port,
            server_pin: server_pin.clone(),
            device_id: device_id.clone(),
            expected_backend: expected_backend.clone(),
            client_directory: client_directory.clone(),
            identity: ClientIdentity {
                name: client_name.to_owned(),
                version: client_version.to_owned(),
            },
        }))?,
    };
    let service = control.daemon_service_id()?;
    Ok(AdmittedConnection { control, service })
}
