//! Local Unix socket handshake, connector, and explicit attach conveniences.
use std::{
    path::{Path, PathBuf},
    sync::Arc,
};

use octarium_api::{BackendError, ErrorCode, WorkspaceKey};
use octarium_protocol::{ClientIdentity, Hello};
use octarium_transport::{TransportError, UnixOutputConnector, connect_unix};

use crate::ipc::{
    BusinessConnection, BusinessConnector, ClientControl, RemoteClient, RemoteError,
    RemoteWorkspace, hello,
};

/// Build local authentication only at the native dialing boundary.
pub fn hello_for_socket(
    socket: &Path,
    client_name: &str,
    client_version: &str,
) -> Result<Hello, RemoteError> {
    let credential = octarium_bootstrap::read_token(socket).map_err(|error| {
        RemoteError::Unauthorized(format!(
            "cannot read the daemon token beside {}: {error}; start the daemon or remove a stale socket",
            socket.display()
        ))
    })?;
    let mut hello = hello(client_name, client_version);
    hello.credential = Some(credential);
    Ok(hello)
}

pub(crate) fn connect_local_at(
    socket: &Path,
    expected_backend: Option<&str>,
    identity: &ClientIdentity,
) -> Result<BusinessConnection, RemoteError> {
    let transport =
        connect_unix(socket).map_err(|e| RemoteError::Transport(TransportError::Io(e)))?;
    let hello = hello_for_socket(socket, &identity.name, &identity.version)?;
    let output = Arc::new(UnixOutputConnector::new(
        socket.to_path_buf(),
        hello.credential.clone().unwrap_or_default(),
    ));
    let (client, bootstrap) = RemoteClient::connect_with_output(transport, &hello, Some(output))?;
    if let Some(expected) = expected_backend
        && client.server().backend_id != expected
    {
        return Err(RemoteError::Operation(BackendError::new(
            ErrorCode::WrongBackend,
            format!(
                "local endpoint {} is backend {}, expected {expected}",
                socket.display(),
                client.server().backend_id
            ),
        )));
    }
    Ok(BusinessConnection { client, bootstrap })
}

pub(crate) fn connect_local(
    socket: &Path,
    identity: &ClientIdentity,
) -> Result<BusinessConnection, RemoteError> {
    connect_local_at(socket, None, identity)
}

/// Explicit local attachment, preserving the original typed connection errors.
/// Unlike a managed profile, this factory never launches a process.
pub(crate) struct LocalSocketConnector {
    pub socket: PathBuf,
    pub identity: ClientIdentity,
}

impl BusinessConnector for LocalSocketConnector {
    fn connect(&self) -> Result<BusinessConnection, RemoteError> {
        connect_local(&self.socket, &self.identity)
    }
}

impl ClientControl {
    /// Attach to an explicit local endpoint; never start a daemon implicitly.
    pub fn connect_socket(
        socket: impl Into<PathBuf>,
        client_name: impl Into<String>,
        client_version: impl Into<String>,
    ) -> Result<Self, RemoteError> {
        Self::connect_with_connector(Arc::new(LocalSocketConnector {
            socket: socket.into(),
            identity: ClientIdentity {
                name: client_name.into(),
                version: client_version.into(),
            },
        }))
    }
}

impl RemoteWorkspace {
    /// Resolve a root using the local native adapter.
    pub fn open(
        socket: impl AsRef<Path>,
        root: impl AsRef<Path>,
        identity: ClientIdentity,
    ) -> Result<Self, RemoteError> {
        Self::open_with_connector(
            Arc::new(LocalSocketConnector {
                socket: socket.as_ref().to_path_buf(),
                identity,
            }),
            root,
        )
    }

    /// Acquire the exact registered identity using the local native adapter.
    pub fn open_key(
        socket: impl AsRef<Path>,
        key: WorkspaceKey,
        identity: ClientIdentity,
    ) -> Result<Self, RemoteError> {
        Self::open_key_with_connector(
            Arc::new(LocalSocketConnector {
                socket: socket.as_ref().to_path_buf(),
                identity,
            }),
            key,
        )
    }
}
