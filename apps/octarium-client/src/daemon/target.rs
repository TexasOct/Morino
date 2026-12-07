//! Daemon connection targets and startup/dial policies.
//!
//! Desktop default launches allow on-demand supervisor startup (`DesktopManaged`),
//! while explicit `--socket`, saved registrations, remote endpoints, and iOS
//! online mode are attach-only (`AttachOnly` / `Remote`).
use std::path::{Path, PathBuf};

#[cfg(test)]
use std::sync::Arc;

use super::{ProfileEndpoint, ProfileError, ProfileRecord};

/// How client startup and reconnect may reach a daemon endpoint.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum DialPolicy {
    /// Try an existing local daemon first and start via supervisor if needed.
    DesktopManaged,
    /// Connect only to an already-running daemon socket; never start a process.
    AttachOnly,
    /// Attach over TCP without local process management.
    Remote,
    #[cfg(test)]
    Connector,
}

/// Target specification captured by the client daemon access layer.
#[derive(Clone)]
pub(crate) enum DaemonTarget {
    Local(crate::management::LocalProfile),
    Remote {
        host: String,
        port: u16,
        expected_backend: Option<String>,
    },
    #[cfg(test)]
    Connector(Arc<dyn crate::ipc::BusinessConnector>),
}

impl DaemonTarget {
    pub(crate) fn from_local_profile(profile: crate::management::LocalProfile) -> Self {
        Self::Local(profile)
    }

    #[cfg(any(test, target_os = "ios"))]
    pub(crate) fn attach(socket: impl Into<PathBuf>) -> Self {
        Self::Local(crate::management::LocalProfile::attach(socket))
    }

    #[cfg(test)]
    pub(crate) fn remote(
        host: impl Into<String>,
        port: u16,
        expected_backend: Option<String>,
    ) -> Self {
        Self::Remote {
            host: host.into(),
            port,
            expected_backend,
        }
    }

    #[cfg(test)]
    pub(crate) fn connector(connector: Arc<dyn crate::ipc::BusinessConnector>) -> Self {
        Self::Connector(connector)
    }

    #[cfg(target_os = "ios")]
    pub(crate) fn ios_attach_default() -> Self {
        Self::attach(default_socket_path())
    }

    pub(crate) fn from_profile_record(record: &ProfileRecord) -> Result<Self, ProfileError> {
        let expected_backend = record
            .expected_backend
            .as_ref()
            .map(|backend| backend.as_str().to_owned());
        match &record.configuration.endpoint {
            ProfileEndpoint::Unix { socket } => {
                let mut profile = crate::management::LocalProfile::attach(socket);
                if let Some(backend) = &expected_backend {
                    profile = profile.with_expected_backend(backend.as_str());
                }
                Ok(Self::Local(profile))
            }
            endpoint if endpoint.remote_tcp().is_some() => {
                let (_, host, port) = endpoint.remote_tcp().expect("checked above");
                Ok(Self::Remote {
                    host,
                    port,
                    expected_backend,
                })
            }
            _ => Err(ProfileError::Unsupported),
        }
    }

    pub(crate) fn policy(&self) -> DialPolicy {
        match self {
            #[cfg(not(any(target_os = "ios", target_os = "android")))]
            Self::Local(profile) if profile.launch().is_some() => DialPolicy::DesktopManaged,
            Self::Local(_) => DialPolicy::AttachOnly,
            Self::Remote { .. } => DialPolicy::Remote,
            #[cfg(test)]
            Self::Connector(_) => DialPolicy::Connector,
        }
    }

    pub(crate) fn local_socket(&self) -> Option<&Path> {
        match self {
            Self::Local(profile) => Some(profile.socket()),
            Self::Remote { .. } => None,
            #[cfg(test)]
            Self::Connector(_) => None,
        }
    }

    pub(crate) fn is_default_local_socket(&self) -> bool {
        self.local_socket() == Some(default_socket_path().as_path())
    }
}

/// The socket a daemon started without `--listen` binds.
pub fn default_socket_path() -> PathBuf {
    octarium_bootstrap::LocalPaths::discover()
        .socket()
        .to_path_buf()
}

/// Capture the normal local launch policy without connecting or touching disk.
/// Every toolkit uses this same profile; explicit external sockets use attach.
/// A mobile client has no companion executables and never starts one, so this
/// exists only where the client may manage the bundled daemon.
#[cfg(not(any(target_os = "ios", target_os = "android")))]
pub fn managed_profile_from_environment() -> crate::management::LocalProfile {
    let paths = octarium_paths::UserPaths::discover();
    // The daemon and the supervisor are part of this installation, not user
    // configuration: they are resolved beside the running executable on every
    // launch, so an upgrade, a moved app or a copied home keeps working and no
    // environment variable can redirect which binary the client starts.
    let launch = crate::management::LocalLaunch::new(
        crate::management::bundled_daemon(),
        crate::management::bundled_supervisor(),
        paths.data(),
        paths.sessions(),
    )
    .capture_environment()
    // A packaged app inherits the launcher's minimal `PATH`; everything the user
    // installed lives on their login shell's path instead.
    .with_path(octarium_bootstrap::launch_path());
    crate::management::LocalProfile::managed(default_socket_path(), launch)
}

/// Whether the iOS shell renders without dialing: the style preview is the
/// default until an endpoint is configured on the device, and
/// `OCTARIUM_IOS_OFFLINE_PREVIEW=0` dials the attach-only profile instead.
#[cfg(target_os = "ios")]
pub(crate) fn ios_offline_preview() -> bool {
    std::env::var_os("OCTARIUM_IOS_OFFLINE_PREVIEW").is_none_or(|value| value != "0")
}
