//! Generic, business-agnostic process supervisor and container infrastructure.
//!
//! Supervises a single primary worker process with bounded crash-loop restarts
//! and planned zero-downtime reloads, while optionally hosting long-lived PTY
//! and piped-stdio child processes across worker restarts over `supervisor.v2`.
//!
//! This crate carries zero domain, wire, UI, or application-specific logic.

pub mod container;
pub mod control;
mod fs_guard;
pub mod model;
#[cfg(feature = "host")]
pub mod runtime;

pub use model::{
    ControlError, EnvMode, ErrorKind, SupervisorConfig, SupervisorSnapshot, WorkerSpec,
    WorkerState,
};
#[cfg(feature = "host")]
pub use runtime::serve;

/// Environment variable passed to the supervised worker pointing at `container.sock`.
pub const CONTAINER_SOCKET_ENV: &str = "SUPERVISOR_CONTAINER_SOCKET";
/// Filename of the synchronous lifecycle control socket inside the state directory.
pub const CONTROL_SOCKET_NAME: &str = "control.sock";
/// Filename of the `supervisor.v2` process container socket inside the state directory.
pub const CONTAINER_SOCKET_NAME: &str = "container.sock";
