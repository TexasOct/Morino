//! Shared fixtures for the service-level suites in `cases/`.
//!
//! Every suite here drives real `morino-daemon` or `morino-supervisor`
//! processes. Resolve them through [`daemon_binary`] and [`supervisor_binary`],
//! which read the absolute paths `scripts/test_client_daemon.py` exports. A
//! bare `cargo nextest` run has no artifact paths and fails loudly instead of
//! testing a stale binary somewhere on `PATH`.

pub mod process;

use std::ffi::OsString;

/// Absolute path to the `morino-daemon` binary under test.
///
/// # Panics
///
/// When `MORINO_TEST_DAEMON` is unset. Run the suite through
/// `python3 scripts/test_client_daemon.py -- cargo nextest run -p morino-service-tests`.
pub fn daemon_binary() -> OsString {
    binary("MORINO_TEST_DAEMON")
}

/// Absolute path to the `morino-supervisor` binary under test.
///
/// # Panics
///
/// When `MORINO_TEST_SUPERVISOR` is unset. See [`daemon_binary`].
pub fn supervisor_binary() -> OsString {
    binary("MORINO_TEST_SUPERVISOR")
}

fn binary(variable: &str) -> OsString {
    std::env::var_os(variable).unwrap_or_else(|| {
        panic!("{variable} is not set; run through scripts/test_client_daemon.py -- <command>")
    })
}
