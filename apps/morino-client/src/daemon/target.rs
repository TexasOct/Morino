//! Daemon connection targets and startup/dial policies.
//!
//! Desktop default launches allow on-demand supervisor startup (`DesktopManaged`),
//! while explicit `--socket`, saved registrations, remote endpoints, and iOS
//! online mode are attach-only (`AttachOnly` / `Remote`).
use std::path::{Path, PathBuf};
#[cfg(test)]
use std::sync::Arc;

use morino_bootstrap::LocalPaths;
use morino_ui_workspace::snapshot::DaemonEndpointSummary;

use super::{ProfileEndpoint, ProfileError, ProfileRecord};
use crate::management::LocalProfile;

/// Target specification captured by the client daemon access layer.
#[derive(Clone)]
pub(crate) enum DaemonTarget {
    Local(LocalProfile),
    Remote {
        host: String,
        port: u16,
        expected_backend: Option<String>,
    },
    PairedTls {
        endpoints: Vec<String>,
        port: u16,
        server_pin: String,
        device_id: String,
        expected_backend: Option<String>,
        credentials_directory: PathBuf,
        relay_address: Option<String>,
    },
    #[cfg(test)]
    Connector(Arc<dyn crate::ipc::BusinessConnector>),
}

impl DaemonTarget {
    pub(crate) fn from_local_profile(profile: LocalProfile) -> Self {
        Self::Local(profile)
    }

    #[cfg(any(test, target_os = "ios"))]
    pub(crate) fn attach(socket: impl Into<PathBuf>) -> Self {
        Self::Local(LocalProfile::attach(socket))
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

    #[cfg(test)]
    pub(crate) fn from_profile_record(record: &ProfileRecord) -> Result<Self, ProfileError> {
        Self::from_profile_record_in(
            record,
            &crate::persistence::preferences::paired_credentials_directory(),
        )
    }

    pub(crate) fn from_profile_record_in(
        record: &ProfileRecord,
        credentials_directory: &Path,
    ) -> Result<Self, ProfileError> {
        let expected_backend = record
            .expected_backend
            .as_ref()
            .map(|backend| backend.as_str().to_owned());
        match &record.configuration.endpoint {
            ProfileEndpoint::Unix { socket } => {
                let mut profile = LocalProfile::attach(socket);
                if let Some(backend) = &expected_backend {
                    profile = profile.with_expected_backend(backend.as_str());
                }
                Ok(Self::Local(profile))
            }
            ProfileEndpoint::PairedTls {
                host,
                port,
                server_pin,
                device_id,
                endpoints,
            } => {
                let list = if *port == 0 {
                    Vec::new()
                } else {
                    let mut list = Vec::with_capacity(endpoints.len() + 1);
                    for ep in endpoints {
                        if !ep.trim().is_empty() && !list.contains(ep) {
                            list.push(ep.clone());
                        }
                    }
                    if !host.trim().is_empty() && !list.contains(host) {
                        list.push(host.clone());
                    }
                    list
                };
                let relay_address = if *port == 0 {
                    crate::daemon::credentials::relay_address_for_device(
                        credentials_directory,
                        device_id,
                    )
                } else {
                    None
                };
                Ok(Self::PairedTls {
                    endpoints: list,
                    port: *port,
                    server_pin: server_pin.clone(),
                    device_id: device_id.clone(),
                    expected_backend,
                    credentials_directory: credentials_directory.to_path_buf(),
                    relay_address,
                })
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

    pub(crate) fn local_socket(&self) -> Option<&Path> {
        match self {
            Self::Local(profile) => Some(profile.socket()),
            Self::Remote { .. } | Self::PairedTls { .. } => None,
            #[cfg(test)]
            Self::Connector(_) => None,
        }
    }

    pub(crate) fn is_default_local_socket(&self) -> bool {
        self.local_socket() == Some(default_socket_path().as_path())
    }

    pub(crate) fn supports_host_pairing(&self) -> bool {
        matches!(self, Self::Local(_) | Self::PairedTls { .. })
    }

    pub(crate) fn endpoint_summary(&self) -> DaemonEndpointSummary {
        match self {
            Self::Local(profile) => DaemonEndpointSummary::Unix {
                socket: profile.socket().to_path_buf(),
            },
            Self::Remote { host, port, .. } => DaemonEndpointSummary::Remote {
                host: host.clone(),
                port: *port,
            },
            Self::PairedTls {
                endpoints,
                port,
                device_id,
                relay_address,
                ..
            } => DaemonEndpointSummary::PairedTls {
                host: if *port == 0 {
                    relay_address.clone().unwrap_or_default()
                } else {
                    endpoints.first().cloned().unwrap_or_default()
                },
                port: *port,
                device_id: device_id.clone(),
            },
            #[cfg(test)]
            Self::Connector(_) => DaemonEndpointSummary::Unix {
                socket: PathBuf::new(),
            },
        }
    }
}

/// The socket a daemon started without `--listen` binds.
pub fn default_socket_path() -> PathBuf {
    LocalPaths::discover().socket().to_path_buf()
}

/// Capture the normal local launch policy without connecting or touching disk.
/// Every toolkit uses this same profile; explicit external sockets use attach.
/// A mobile client has no companion executables and never starts one, so this
/// exists only where the client may manage the bundled daemon.
#[cfg(not(any(target_os = "ios", target_os = "android")))]
pub fn managed_profile_from_environment() -> LocalProfile {
    let paths = morino_paths::UserPaths::discover();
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
    .with_path(morino_bootstrap::launch_path())
    .with_state_dir(paths.supervisor_runtime())
    .with_layout_root(paths.root());
    LocalProfile::managed(default_socket_path(), launch)
}

/// Whether the iOS shell renders without dialing. Simulator builds default to
/// the offline style preview (`MORINO_IOS_OFFLINE_PREVIEW=0` dials the
/// attach-only profile instead). Physical iOS device builds default to online
/// attach mode so SpringBoard launches can pair and connect to remote daemons
/// (`MORINO_IOS_OFFLINE_PREVIEW=1` opts into the offline preview).
#[cfg(target_os = "ios")]
pub(crate) fn ios_offline_preview() -> bool {
    #[cfg(target_abi = "sim")]
    {
        std::env::var_os("MORINO_IOS_OFFLINE_PREVIEW").is_none_or(|value| value != "0")
    }
    #[cfg(not(target_abi = "sim"))]
    {
        std::env::var_os("MORINO_IOS_OFFLINE_PREVIEW").is_some_and(|value| value == "1")
    }
}
