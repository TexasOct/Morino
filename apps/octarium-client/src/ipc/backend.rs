//! The production `Backend` and `RemoteWorkspace` facade over a daemon connection.

mod remote_backend;
pub(super) mod shared_observation;
mod workspace;

pub use remote_backend::RemoteBackend;
pub(crate) use remote_backend::map_request_error;
#[cfg(any(test, feature = "service-tests"))]
pub(crate) use remote_backend::remote_failed;
pub use workspace::RemoteWorkspace;

#[cfg(test)]
mod tests;
