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
use std::sync::Arc;

use crate::management::LocalProfile;
#[cfg(not(any(target_os = "ios", target_os = "android")))]
use crate::management::{Connector, DaemonManager, FailureKind, ManagementError};
use octarium_api::ServiceId;
use octarium_protocol::ClientIdentity;
#[cfg(not(any(target_os = "ios", target_os = "android")))]
use octarium_transport::TransportError;
use octarium_transport::{TcpOutputConnector, connect_tcp};

use super::target::DaemonTarget;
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

    /// Connect to a remote daemon endpoint (`tcp://` / `octarium://`) with an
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
    };
    let service = control.daemon_service_id()?;
    Ok(AdmittedConnection { control, service })
}
