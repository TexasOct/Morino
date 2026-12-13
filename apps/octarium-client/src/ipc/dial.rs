//! Native daemon dialing helpers owned by the IPC layer.
mod daemon;
mod local;
mod local_tls;
pub use daemon::LocalDaemon;
pub(crate) use local::connect_local;
#[cfg(any(target_os = "ios", target_os = "android"))]
pub(crate) use local::connect_local_at;
pub use local::hello_for_socket;
