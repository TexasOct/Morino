//! One desktop launch sequence for every host.
//!
//! Arguments, the single-instance lock, logging, the process profile and the
//! presentation store are decided here once. A host adapter supplies only its
//! event loop and native components, then hands the exit code back.

use std::{process::ExitCode, sync::Mutex, time::Instant};

use super::Host;

/// What a host owns until its event loop returns.
pub(crate) struct Session {
    logging: Option<octarium_logging::LoggingGuard>,
    started: Instant,
    /// Another copy of this bundle must not start while this one runs.
    _desktop: octarium_paths::private::DeploymentLock,
}

static ACTIVE_SESSION: Mutex<Option<Session>> = Mutex::new(None);

/// Runs every step before a host's event loop.
///
/// `Err` carries the exit code of a launch that finished without a window:
/// help, a daemon command, invalid arguments, or a second desktop instance.
pub(crate) fn prepare(host: Host) -> Result<Session, ExitCode> {
    super::install(host);
    let (socket, registered) = match crate::nsh::launch::parse(std::env::args_os().skip(1)) {
        Ok(crate::nsh::launch::Launch::Help) => {
            println!(
                "{}\n{}",
                crate::nsh::launch::help(),
                crate::nsh::launch::DAEMON_HELP
            );
            return Err(ExitCode::SUCCESS);
        }
        Ok(crate::nsh::launch::Launch::Daemons(command)) => {
            return Err(crate::nsh::launch::daemons::run(command));
        }
        Ok(crate::nsh::launch::Launch::Registered(id)) => {
            match crate::nsh::launch::registered_profile(&id) {
                Ok(profile) => {
                    crate::nsh::process::publish_startup_profile(id);
                    (None, Some(profile))
                }
                Err(error) => {
                    eprintln!("{error}");
                    return Err(ExitCode::FAILURE);
                }
            }
        }
        Ok(crate::nsh::launch::Launch::Normal { socket }) => (socket, None),
        Err(error) => {
            eprintln!("{error}");
            return Err(ExitCode::FAILURE);
        }
    };
    let desktop = match crate::updates::startup::enter() {
        Ok(guard) => guard,
        Err(error) => {
            eprintln!("could not acquire desktop startup lock: {error}");
            return Err(ExitCode::FAILURE);
        }
    };
    let logging = crate::logging::begin(
        if socket.is_some() || registered.is_some() {
            crate::logging::LaunchMode::Attach
        } else {
            crate::logging::LaunchMode::Managed
        },
        host.logging(),
    );
    let profile = registered.unwrap_or_else(|| match socket {
        Some(path) => crate::management::LocalProfile::attach(path),
        None => crate::daemon::managed_profile_from_environment(),
    });
    crate::nsh::process::publish_profile(profile);
    crate::nsh::process::prepare_presentation_store();
    Ok(Session {
        logging,
        started: Instant::now(),
        _desktop: desktop,
    })
}

/// Retains a prepared desktop session for runners whose entry (`nsh-macos-app`)
/// only calls back on shutdown or restart rather than returning to caller `main`.
pub(crate) fn retain(session: Session) {
    *ACTIVE_SESSION.lock().unwrap_or_else(|p| p.into_inner()) = Some(session);
}

/// Releases any stashed desktop session (flushing logging and dropping the
/// desktop lock). Safe to call multiple times.
pub(crate) fn release_desktop_resources() {
    let session = ACTIVE_SESSION
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .take();
    if let Some(session) = session {
        let _ = crate::logging::finish(session.logging, session.started.elapsed(), ExitCode::SUCCESS);
    }
}

/// Shared teardown after a host's event loop returns.
#[cfg_attr(not(feature = "gpui"), allow(dead_code))]
pub(crate) fn finish(session: Session, code: ExitCode) -> ExitCode {
    crate::nsh::framework::tray::clear();
    let _ = crate::nsh::process::finish_preferences(false);
    crate::logging::finish(session.logging, session.started.elapsed(), code)
}
