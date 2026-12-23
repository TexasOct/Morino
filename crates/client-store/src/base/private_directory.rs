//! Shared private document IO only. No operation state machine or execution grant.
use std::fmt::Display;
#[cfg(all(test, unix))]
mod tests;
use octarium_api::{BackendError, ErrorCode};

#[cfg(unix)]
mod unix;
#[cfg(unix)]
pub use unix::Directory;
#[cfg(not(unix))]
mod unsupported;
#[cfg(not(unix))]
pub use unsupported::Directory;

fn storage(code: ErrorCode, detail: impl Display) -> BackendError {
    BackendError::new(code, detail.to_string())
}
