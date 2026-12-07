//! Local composition conveniences. Business adapters only capture the factory.
use std::{
    path::{Path, PathBuf},
    sync::Arc,
};

use crate::management::LocalProfile;
use octarium_protocol::ClientIdentity;

use super::connector::LocalSocketConnector;
use crate::ipc::{ClientControl, RemoteError, RemoteWorkspace};

impl ClientControl {
    /// Attach to an explicit local endpoint; never start a daemon implicitly.
    pub fn connect_socket(
        socket: impl Into<PathBuf>,
        client_name: impl Into<String>,
        client_version: impl Into<String>,
    ) -> Result<Self, RemoteError> {
        Self::connect_profile(
            LocalProfile::attach(socket.into()),
            client_name,
            client_version,
        )
    }

    /// Capture local startup authority at the native composition boundary.
    ///
    /// A desktop client may start the bundled daemon when nothing answers; a
    /// mobile client only attaches to the profile's socket.
    pub fn connect_profile(
        profile: LocalProfile,
        client_name: impl Into<String>,
        client_version: impl Into<String>,
    ) -> Result<Self, RemoteError> {
        crate::daemon::dial::connect_profile(profile, client_name, client_version)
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
        crate::daemon::dial::connect_remote_endpoint(
            host,
            port,
            expected_backend,
            client_name,
            client_version,
        )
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
        key: octarium_api::WorkspaceKey,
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
