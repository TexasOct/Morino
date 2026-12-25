use std::{ffi::OsString, path::PathBuf};

use crate::{
    daemon::{ProfileId, ProfileStore},
    management::LocalProfile,
};

pub(crate) mod daemons;

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Launch {
    Help,
    Normal { socket: Option<PathBuf> },
    Registered(ProfileId),
    Daemons(daemons::Command),
}

pub(crate) fn help() -> &'static str {
    "morino [--socket PATH]\n\nStart the Morino NSH client. Default startup manages the local daemon through its adjacent daemon and supervisor companions. An explicit --socket is attach-only; failed business operations are never replayed."
}

pub(crate) const DAEMON_HELP: &str = "\nDaemon registrations (offline; no remote daemon required):\n  daemons list\n  daemons add-local ID LABEL /absolute/daemon.sock\n  daemons edit-local ID LABEL /absolute/daemon.sock\n  daemons add-url ID LABEL tcp://HOST:PORT\n  daemons edit-url ID LABEL tcp://HOST:PORT\n  daemons add-remote ID LABEL HOST PORT [SPKI_SHA256]\n  daemons edit-remote ID LABEL HOST PORT [SPKI_SHA256]\n  daemons remove ID\n  daemons check ID        Verify daemon identity, then disconnect\n  --daemon ID             Open a previously verified local registration\n\nURL profiles (tcp:// or morino://) connect over TCP without auth for now; pinned QUIC profiles remain unavailable until QUIC pairing lands. Local registrations are attach-only. Removal never stops a daemon or deletes its data.";

pub(crate) fn registered_profile(id: &ProfileId) -> Result<LocalProfile, String> {
    ProfileStore::new(crate::persistence::preferences::client_directory())
        .and_then(|store| store.local_profile(id))
        .map_err(|e| e.to_string())
}

fn is_psn_arg(argument: &OsString) -> bool {
    argument
        .to_str()
        .is_some_and(|text| text.starts_with("-psn_"))
}

fn is_macos_defaults_value_flag(argument: &OsString) -> bool {
    matches!(
        argument.to_str(),
        Some(
            "-ApplePersistenceIgnoreState"
                | "-NSShowAppCentricOpenPanelInsteadOfUntitledFile"
                | "-AppleWindowTabbingMode"
        )
    )
}

// Parsing only returns a launch plan: no profile, environment policy or native setup.
pub(crate) fn parse(arguments: impl IntoIterator<Item = OsString>) -> Result<Launch, String> {
    let mut arguments = arguments.into_iter().peekable();
    while let Some(argument) = arguments.peek() {
        if is_psn_arg(argument) || argument == "--fps" {
            arguments.next();
        } else if is_macos_defaults_value_flag(argument) {
            arguments.next();
            let _ = arguments.next();
        } else {
            break;
        }
    }
    if arguments
        .peek()
        .is_some_and(|argument| argument == "daemons")
    {
        arguments.next();
        return daemons::parse(arguments).map(Launch::Daemons);
    }
    let mut socket = None;
    let mut registered = None;
    while let Some(argument) = arguments.next() {
        if is_psn_arg(&argument) || argument == "--fps" {
            continue;
        } else if is_macos_defaults_value_flag(&argument) {
            let _ = arguments.next();
        } else if argument == "--help" || argument == "-h" {
            return Ok(Launch::Help);
        } else if argument == "--daemon" {
            if registered.is_some() {
                return Err("Duplicate argument: --daemon".into());
            }
            let value = arguments
                .next()
                .ok_or("--daemon requires a profile ID")?
                .into_string()
                .map_err(|_| "profile ID must be UTF-8")?;
            registered = Some(ProfileId::parse(value).map_err(|e| e.to_string())?);
        } else if argument == "--socket" {
            if socket.is_some() {
                return Err("Duplicate argument: --socket".into());
            }
            let path = arguments.next().ok_or("--socket requires a path")?;
            socket = Some(PathBuf::from(path));
        } else {
            return Err(format!(
                "Unknown argument: {}. Use --help.",
                argument.to_string_lossy()
            ));
        }
    }
    if let Some(id) = registered {
        if socket.is_some() {
            return Err("--daemon cannot be combined with --socket".into());
        }
        return Ok(Launch::Registered(id));
    }
    Ok(Launch::Normal { socket })
}

/// Extracts an explicit `--socket` or `--daemon` launch override when running
/// under an NSH TSX runner whose own flags may precede or follow ours.
pub(crate) fn parse_tsx_profile(arguments: impl IntoIterator<Item = OsString>) -> Option<Launch> {
    let mut arguments = arguments.into_iter();
    let mut socket = None;
    let mut registered = None;
    while let Some(argument) = arguments.next() {
        if argument == "--socket" {
            if socket.is_none()
                && let Some(path) = arguments.next()
            {
                socket = Some(PathBuf::from(path));
            }
        } else if argument == "--daemon" {
            if registered.is_none()
                && let Some(value) = arguments.next().and_then(|v| v.into_string().ok())
                && let Ok(id) = ProfileId::parse(value)
            {
                registered = Some(id);
            }
        }
    }
    if let Some(id) = registered {
        return Some(Launch::Registered(id));
    }
    socket.map(|socket| Launch::Normal {
        socket: Some(socket),
    })
}

#[cfg(test)]
mod tests;
