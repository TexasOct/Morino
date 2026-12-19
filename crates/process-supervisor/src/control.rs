//! Synchronous Unix-socket control client for `<state_dir>/control.sock`.
use std::{
    io::{self, Read, Write},
    os::unix::net::UnixStream,
    path::Path,
    time::Duration,
};

use crate::{
    CONTROL_SOCKET_NAME,
    fs_guard::{is_absent, read_json},
    model::{ControlError, ErrorKind, SupervisorSnapshot},
};

const MAX_REPLY_BYTES: u64 = 65_536;
const DEFAULT_TIMEOUT: Duration = Duration::from_secs(2);
const RELOAD_TIMEOUT: Duration = Duration::from_secs(15);

/// Send a `v1 observe` query and return the live snapshot.
pub fn observe(state_dir: &Path) -> Result<SupervisorSnapshot, ControlError> {
    request(state_dir, "observe", DEFAULT_TIMEOUT)
}

/// Send a `v1 ensure` request so the supervisor starts its worker if idle.
pub fn ensure(state_dir: &Path) -> Result<SupervisorSnapshot, ControlError> {
    request(state_dir, "ensure", DEFAULT_TIMEOUT)
}

/// Send a `v1 reload` request for a planned worker restart without stopping
/// hosted container processes or consuming the crash-loop budget.
pub fn reload(state_dir: &Path) -> Result<SupervisorSnapshot, ControlError> {
    request(state_dir, "reload", RELOAD_TIMEOUT).map_err(|error| {
        if error.kind() == ErrorKind::Io {
            ControlError::new(ErrorKind::Unavailable, "reload", error.detail().to_owned())
        } else {
            error
        }
    })
}

/// Fire-and-forget `v1 stop` request ending the worker and exiting the supervisor.
pub fn stop(state_dir: &Path) -> io::Result<()> {
    let mut stream = UnixStream::connect(state_dir.join(CONTROL_SOCKET_NAME))?;
    stream.set_write_timeout(Some(DEFAULT_TIMEOUT))?;
    stream.write_all(b"v1 stop")?;
    stream.shutdown(std::net::Shutdown::Write)
}

/// Reads the last persisted `status.json` snapshot without connecting.
pub fn read_cached_snapshot(state_dir: &Path) -> io::Result<Option<SupervisorSnapshot>> {
    match read_json::<SupervisorSnapshot>(&state_dir.join("status.json")) {
        Ok(snapshot) => Ok(Some(snapshot)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

/// Returns true if a control-socket error indicates no supervisor is listening.
pub fn is_unavailable(error: &ControlError) -> bool {
    error.kind() == ErrorKind::Unavailable
}

fn request(
    state_dir: &Path,
    verb: &str,
    read_timeout: Duration,
) -> Result<SupervisorSnapshot, ControlError> {
    let mut stream = UnixStream::connect(state_dir.join(CONTROL_SOCKET_NAME)).map_err(|error| {
        let kind = if is_absent(&error) {
            ErrorKind::Unavailable
        } else {
            ErrorKind::Io
        };
        ControlError::new(
            kind,
            "control",
            format!("supervisor control socket error: {error}"),
        )
    })?;
    stream.set_read_timeout(Some(read_timeout))?;
    stream.set_write_timeout(Some(DEFAULT_TIMEOUT))?;
    stream.write_all(format!("v1 {verb}").as_bytes())?;
    stream.shutdown(std::net::Shutdown::Write)?;
    let mut bytes = Vec::new();
    stream.take(MAX_REPLY_BYTES + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > MAX_REPLY_BYTES {
        return Err(ControlError::new(
            ErrorKind::InvalidState,
            "control",
            "supervisor reply exceeds limit",
        ));
    }
    serde_json::from_slice(&bytes).map_err(|error| {
        ControlError::new(
            ErrorKind::InvalidState,
            "control",
            format!("invalid supervisor reply: {error}"),
        )
    })
}
