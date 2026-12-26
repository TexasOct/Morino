//! One desktop launch sequence for every host.
//!
//! The Rust binary parses CLI arguments first; then both desktop entries and
//! the TSX bootstrap share session preparation (single-instance lock, logging,
//! profile and presentation store) and one teardown path. A host adapter
//! supplies only its event loop and native components.

use std::{ffi::OsStr, process::ExitCode, sync::Mutex, time::Instant};

use morino_logging::LoggingGuard;
use morino_paths::private::DeploymentLock;

use super::Host;
use crate::{core::launch::Launch, logging::LaunchMode, management::LocalProfile};

/// Explicit development opt-in for running parallel client builds.
const PARALLEL_DEV_FLAG: &str = "MORINO_DEV_PARALLEL";

/// What a host owns until its event loop returns.
pub(crate) struct Session {
    logging: Option<LoggingGuard>,
    started: Instant,
    /// Another copy of this bundle must not start while this one runs.
    _desktop: Option<DeploymentLock>,
}

/// Rust-host launch input resolved from CLI arguments.
pub(crate) struct LaunchInput {
    pub(crate) profile: LocalProfile,
    pub(crate) mode: LaunchMode,
}

static ACTIVE_SESSION: Mutex<Option<Session>> = Mutex::new(None);

/// Parses the Rust binary's launch arguments before profile and native startup.
///
/// `Err` carries the exit code of a launch that finished without a window:
/// help, a daemon command, invalid arguments, or an unreadable registration.
pub(crate) fn prepare_cli() -> Result<LaunchInput, ExitCode> {
    let (profile, mode) = match crate::core::launch::parse(std::env::args_os().skip(1)) {
        Ok(Launch::Help(text)) => {
            print!("{text}");
            return Err(ExitCode::SUCCESS);
        }
        Ok(Launch::Daemons(command)) => {
            return Err(crate::core::launch::daemons::run(command));
        }
        Ok(Launch::Registered(id)) => match crate::core::launch::registered_profile(&id) {
            Ok(profile) => {
                crate::core::process::publish_startup_profile(id);
                (profile, LaunchMode::Attach)
            }
            Err(error) => {
                eprintln!("{error}");
                return Err(ExitCode::FAILURE);
            }
        },
        Ok(Launch::Normal { socket }) => {
            let mode = if socket.is_some() {
                LaunchMode::Attach
            } else {
                LaunchMode::Managed
            };
            let profile = match socket {
                Some(path) => LocalProfile::attach(path),
                None => crate::daemon::managed_profile_from_environment(),
            };
            (profile, mode)
        }
        Err(error) => {
            eprintln!("{error}");
            return Err(ExitCode::FAILURE);
        }
    };
    Ok(LaunchInput { profile, mode })
}

/// Adopts the current per-user layout before opening any client store or
/// profile registration. Mirrors `main.rs` for the TSX NSH runner entry.
pub(crate) fn ensure_current_layout() -> Result<(), ExitCode> {
    if let Err(error) = morino_bootstrap::layout::ensure_current_layout() {
        eprintln!("morino layout upgrade failed: {error}");
        return Err(ExitCode::FAILURE);
    }
    Ok(())
}

/// Resolves launch profile/mode for the TSX entry, honoring `--socket` and
/// `--daemon` overrides while tolerating NSH runner flags.
pub(crate) fn prepare_tsx_launch() -> LaunchInput {
    match crate::core::launch::parse_tsx_profile(std::env::args_os().skip(1)) {
        Some(Launch::Registered(id)) => match crate::core::launch::registered_profile(&id) {
            Ok(profile) => {
                crate::core::process::publish_startup_profile(id);
                LaunchInput {
                    profile,
                    mode: LaunchMode::Attach,
                }
            }
            Err(error) => {
                eprintln!("{error}");
                LaunchInput {
                    profile: crate::daemon::managed_profile_from_environment(),
                    mode: LaunchMode::Managed,
                }
            }
        },
        Some(Launch::Normal { socket: Some(path) }) => LaunchInput {
            profile: LocalProfile::attach(path),
            mode: LaunchMode::Attach,
        },
        _ => LaunchInput {
            profile: crate::daemon::managed_profile_from_environment(),
            mode: LaunchMode::Managed,
        },
    }
}

/// Runs every shared step before a host's event loop or TSX bootstrap.
pub(crate) fn prepare_session(
    host: Host,
    profile: LocalProfile,
    mode: LaunchMode,
) -> Result<Session, ExitCode> {
    super::install(host);
    let desktop = match acquire_instance_lock() {
        Ok(lock) => lock,
        Err(error) => {
            eprintln!("could not acquire desktop startup lock: {error}");
            return Err(ExitCode::FAILURE);
        }
    };
    let logging = crate::logging::begin(mode, host.logging());
    crate::core::process::publish_profile(profile);
    crate::core::process::prepare_presentation_store();
    Ok(Session {
        logging,
        started: Instant::now(),
        _desktop: desktop,
    })
}

/// Whether this process runs under NSH's headless test runner.
pub(crate) fn test_mode() -> bool {
    std::env::var_os("NSH_TEST_MODE").is_some()
        || std::env::current_exe()
            .ok()
            .and_then(|path| {
                path.file_stem()
                    .map(|stem| stem.to_string_lossy().into_owned())
            })
            .is_some_and(|stem| stem.contains("nsh-app-") && stem.ends_with("-test"))
}

fn allow_parallel_dev(debug_build: bool, flag: Option<&OsStr>) -> bool {
    debug_build && flag.is_some_and(|value| value == "1")
}

fn acquire_instance_lock() -> std::io::Result<Option<DeploymentLock>> {
    if test_mode() {
        return Ok(None);
    }
    if allow_parallel_dev(
        cfg!(debug_assertions),
        std::env::var_os(PARALLEL_DEV_FLAG).as_deref(),
    ) {
        return Ok(None);
    }
    crate::updates::startup::enter().map(Some)
}

/// Retains a prepared session until the host's exit or teardown path finishes it.
pub(crate) fn retain(session: Session) {
    *ACTIVE_SESSION.lock().unwrap_or_else(|p| p.into_inner()) = Some(session);
}

/// Shared teardown after a host's event loop returns.
pub(crate) fn finish(session: Session, code: ExitCode) -> ExitCode {
    let _ = crate::core::process::finish_preferences();
    crate::logging::finish(session.logging, session.started.elapsed(), code)
}

/// Finishes the retained session once; returns the resulting exit code.
pub(crate) fn finish_active(code: ExitCode) -> Option<ExitCode> {
    let session = ACTIVE_SESSION
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .take()?;
    Some(finish(session, code))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parallel_dev_requires_debug_build_and_explicit_flag() {
        assert!(allow_parallel_dev(true, Some(OsStr::new("1"))));
        assert!(!allow_parallel_dev(false, Some(OsStr::new("1"))));
        assert!(!allow_parallel_dev(true, Some(OsStr::new("0"))));
        assert!(!allow_parallel_dev(true, None));
    }

    #[test]
    fn parse_tsx_profile_honors_socket_and_daemon_flags_and_ignores_runner_args() {
        use std::ffi::OsString;
        assert_eq!(
            crate::core::launch::parse_tsx_profile(vec![
                OsString::from("--dev"),
                OsString::from("--fps"),
            ]),
            None
        );
        assert_eq!(
            crate::core::launch::parse_tsx_profile(vec![
                OsString::from("-ApplePersistenceIgnoreState"),
                OsString::from("YES"),
                OsString::from("--socket"),
                OsString::from("/tmp/morino.sock"),
            ]),
            Some(Launch::Normal {
                socket: Some(std::path::PathBuf::from("/tmp/morino.sock")),
            })
        );
        assert!(matches!(
            crate::core::launch::parse_tsx_profile(vec![
                OsString::from("--daemon"),
                OsString::from("remote-dev"),
            ]),
            Some(Launch::Registered(_))
        ));
    }
}
