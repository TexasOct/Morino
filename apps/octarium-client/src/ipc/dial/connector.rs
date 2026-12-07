//! Compatibility re-exports to the daemon access layer (`crate::daemon`).
pub use crate::daemon::default_socket_path;
pub(crate) use crate::daemon::dial::LocalSocketConnector;
pub use crate::daemon::dial::hello_for_socket;
#[cfg(not(any(target_os = "ios", target_os = "android")))]
pub use crate::daemon::managed_profile_from_environment;
